//! The Wasm build's allocator: std's own dlmalloc, given memory in large pieces.
//!
//! std's allocator on this target grows the memory by the size of each request rounded up to 64 KiB.
//! A large world build then grows it very many times, and spends most of its time in `malloc`.
//! Here each growth is at least 32 MiB or an eighth of the memory, so a build up to the 4 GB ceiling
//! grows it a few dozen times.
//!
//! A piece never reaches past the 4 GB ceiling, and a refused piece is asked for again smaller, down to
//! the request itself. So a scene that fits with std's allocator still fits, also one that peaks just
//! under 4 GB.
//!
//! The addresses handed out start as those of std's allocator. dlmalloc carves blocks from the top of one
//! contiguous segment in both cases, and only the size of the free top differs. That matters because std
//! seeds `RandomState` from a heap address on this target, at the first map, so the order of every
//! `HashMap` follows the address of that first allocation.

/// The Wasm page.
const PAGE: usize = 64 * 1024;
/// A wasm32 memory holds at most 4 GB.
const MAX_PAGES: usize = 65_536;
/// The smallest piece, in pages (32 MiB).
const STEP_PAGES: usize = 512;

/// The growths to try for a request of `bytes` while the memory holds `pages` pages, largest first:
/// a large piece within the ceiling, then halves of it, then the request alone. Empty when even the
/// request does not fit.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn growths(bytes: usize, pages: usize) -> impl Iterator<Item = usize> {
    let need = bytes.div_ceil(PAGE);
    let left = MAX_PAGES.saturating_sub(pages);
    let fits = need <= left;
    let large = need.max(STEP_PAGES).max(pages / 8).min(left);
    let smaller = std::iter::successors(Some(large), |&p| Some(p / 2)).take_while(move |&p| p > need);
    smaller.chain(std::iter::once(need)).filter(move |_| fits)
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use super::{PAGE, growths};
    use core::alloc::{GlobalAlloc, Layout};
    use core::arch::wasm32;
    use core::cell::{Cell, UnsafeCell};
    use core::ptr;
    use dlmalloc::{Allocator, Dlmalloc};

    unsafe extern "C" {
        static __heap_base: u8;
        static __heap_end: u8;
    }

    /// Memory for dlmalloc: first the free memory the linker leaves after the data and the stack, as std's
    /// allocator does, then pieces of the grown memory.
    pub(super) struct Pieces {
        linker_heap_used: Cell<bool>,
        pub(super) grows: Cell<u32>,
    }

    impl Pieces {
        fn grow(&self, pages: usize) -> Option<(*mut u8, usize, u32)> {
            let prev = wasm32::memory_grow(0, pages);
            if prev == usize::MAX {
                return None;
            }
            self.grows.set(self.grows.get() + 1);
            let base = prev * PAGE;
            let size = pages * PAGE;
            // A block may not end at the top of the address space. dlmalloc's own System keeps 16 bytes back.
            let size = if base.wrapping_add(size) == 0 { size - 16 } else { size };
            Some((base as *mut u8, size, 0))
        }
    }

    // SAFETY: the methods follow dlmalloc's contract: a piece is fresh zeroed memory that is never handed
    // out twice, and nothing is given back.
    unsafe impl Allocator for Pieces {
        fn alloc(&self, size: usize) -> (*mut u8, usize, u32) {
            if size != 0 && !self.linker_heap_used.replace(true) {
                let base = ptr::addr_of!(__heap_base) as usize;
                let end = ptr::addr_of!(__heap_end) as usize;
                if base != 0 && end > base && end - base >= size {
                    return (base as *mut u8, end - base, 0);
                }
            }
            growths(size, wasm32::memory_size(0))
                .find_map(|pages| self.grow(pages))
                .unwrap_or((ptr::null_mut(), 0, 0))
        }

        fn remap(&self, _ptr: *mut u8, _old: usize, _new: usize, _can_move: bool) -> *mut u8 {
            ptr::null_mut()
        }

        fn free_part(&self, _ptr: *mut u8, _old: usize, _new: usize) -> bool {
            false
        }

        fn free(&self, _ptr: *mut u8, _size: usize) -> bool {
            false
        }

        fn can_release_part(&self, _flags: u32) -> bool {
            false
        }

        fn allocates_zeros(&self) -> bool {
            true
        }

        fn page_size(&self) -> usize {
            PAGE
        }
    }

    pub(super) struct Heap {
        pub(super) dlmalloc: UnsafeCell<Dlmalloc<Pieces>>,
        /// Bytes handed out now, and the most at any time. For measurements: grown pages that were never
        /// handed out take no RAM.
        live: Cell<usize>,
        pub(super) peak: Cell<usize>,
    }

    impl Heap {
        fn handed(&self, ptr: *mut u8, add: usize, sub: usize) -> *mut u8 {
            if !ptr.is_null() {
                let live = self.live.get() - sub + add;
                self.live.set(live);
                self.peak.set(self.peak.get().max(live));
            }
            ptr
        }
    }

    // SAFETY: the world module runs on one thread. It is built without the atomics target feature.
    unsafe impl Sync for Heap {}

    #[global_allocator]
    pub(super) static HEAP: Heap = Heap {
        dlmalloc: UnsafeCell::new(Dlmalloc::new_with_allocator(Pieces {
            linker_heap_used: Cell::new(false),
            grows: Cell::new(0),
        })),
        live: Cell::new(0),
        peak: Cell::new(0),
    };

    // The same calls std's allocator makes on this target.
    unsafe impl GlobalAlloc for Heap {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let ptr = unsafe { (*self.dlmalloc.get()).malloc(layout.size(), layout.align()) };
            self.handed(ptr, layout.size(), 0)
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let ptr = unsafe { (*self.dlmalloc.get()).calloc(layout.size(), layout.align()) };
            self.handed(ptr, layout.size(), 0)
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { (*self.dlmalloc.get()).free(ptr, layout.size(), layout.align()) }
            self.live.set(self.live.get() - layout.size());
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            let old = layout.size();
            let ptr = unsafe { (*self.dlmalloc.get()).realloc(ptr, old, layout.align(), new_size) };
            self.handed(ptr, new_size, old)
        }
    }
}

/// How many times the memory has grown.
#[cfg(target_arch = "wasm32")]
pub(crate) fn grows() -> u32 {
    // SAFETY: one thread, and no allocation is in progress while this reads.
    unsafe { (*wasm::HEAP.dlmalloc.get()).allocator().grows.get() }
}

/// The most bytes handed out at any time.
#[cfg(target_arch = "wasm32")]
pub(crate) fn peak() -> usize {
    wasm::HEAP.peak.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(bytes: usize, pages: usize) -> Vec<usize> {
        growths(bytes, pages).collect()
    }

    #[test]
    fn below_the_ceiling_a_growth_is_at_least_32_mib_or_an_eighth_of_the_memory() {
        // a small request on a small memory: 32 MiB first
        assert_eq!(all(100, 16)[0], STEP_PAGES);
        // on 1 GB (16,384 pages): an eighth, 2,048 pages
        assert_eq!(all(100, 16_384)[0], 2_048);
        // a request larger than both is taken whole
        assert_eq!(all(300 << 20, 16_384), vec![4_800]);
        // every list ends with the request alone
        assert_eq!(*all(100, 16_384).last().unwrap(), 1);
        assert_eq!(all(PAGE + 1, 16).last(), Some(&2));
    }

    #[test]
    fn at_the_ceiling_a_growth_takes_only_what_is_left() {
        // 3.9 GB in use: an eighth would be 7,987 pages, but only 1,638 are left
        let pages = MAX_PAGES - 1_638;
        assert_eq!(all(100, pages)[0], 1_638);
        assert!(all(100, pages).iter().all(|&p| p <= 1_638));
        // exactly full: nothing fits
        assert!(all(1, MAX_PAGES).is_empty());
        // a request larger than what is left fails at once
        assert!(all(2 * PAGE, MAX_PAGES - 1).is_empty());
        // a request of exactly what is left is tried
        assert_eq!(all(PAGE, MAX_PAGES - 1), vec![1]);
    }

    #[test]
    fn a_refused_piece_is_asked_for_again_smaller_down_to_the_request() {
        // 1 GB in use, a 1 MiB request: 2,048, then halves down to 16 pages, which is the request
        assert_eq!(all(1 << 20, 16_384), vec![2_048, 1_024, 512, 256, 128, 64, 32, 16]);
        // each try is smaller than the one before, and none is smaller than the request
        let tries = all(3 * PAGE + 5, 30_000);
        assert!(tries.windows(2).all(|w| w[0] > w[1]));
        assert_eq!(*tries.last().unwrap(), 4);
        assert!(tries.iter().all(|&p| p >= 4));
    }
}
