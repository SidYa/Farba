//! The WASM heap grows in large steps.
//!
//! The default allocator grows the memory by 64 KB at a time, and in WebView2 every growth
//! costs time proportional to the whole memory (~2.5 ms per GB): opening the sixth 24 MP
//! image took 10 s that way. When an allocation had to grow the memory, this wrapper grows
//! it by another `STEP` right away and gives that to the allocator as free space.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

const STEP: usize = 32 << 20;

struct Heap;

#[global_allocator]
static HEAP: Heap = Heap;

/// Memory size (in pages) after the last growth.
static PAGES: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn after_alloc() {
    let pages = core::arch::wasm32::memory_size(0);
    if pages != PAGES.load(Ordering::Relaxed) {
        reserve();
    }
}

#[cold]
fn reserve() {
    // Freed at once: the block joins the free space at the end of the heap. Near the 4 GB
    // limit it may not fit; then the allocator goes on in its own small steps.
    let layout = Layout::new::<[u64; STEP / 8]>();
    // SAFETY: the layout is not empty; the block is freed with the layout it was made with.
    unsafe {
        let p = System.alloc(layout);
        if !p.is_null() {
            System.dealloc(p, layout);
        }
    }
    PAGES.store(core::arch::wasm32::memory_size(0), Ordering::Relaxed);
}

// SAFETY: every call is forwarded to the system allocator.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        after_alloc();
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        after_alloc();
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        after_alloc();
        p
    }
}
