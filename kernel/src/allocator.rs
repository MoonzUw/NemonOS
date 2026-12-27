use linked_list_allocator::LockedHeap;

/// 96 MiB: cabe o back buffer + o papel de parede em cache até 2560x1440 (2 x 14,7 MB),
/// o Doom (uns 8 MiB de zona + 1 MiB de buffers) e os programas Linux.
pub const HEAP_SIZE: usize = 96 * 1024 * 1024;

#[repr(align(16))]
struct AlignedHeap([u8; HEAP_SIZE]);

static mut HEAP_MEM: AlignedHeap = AlignedHeap([0; HEAP_SIZE]);

#[global_allocator]
static ALLOCATOR: LockedHeap = LockedHeap::empty();

pub fn init_heap() {
    unsafe {
        let start = core::ptr::addr_of_mut!(HEAP_MEM.0) as *mut u8;
        ALLOCATOR.lock().init(start, HEAP_SIZE);
    }
}

/// Bytes em uso no heap.
pub fn used() -> usize {
    x86_64::instructions::interrupts::without_interrupts(|| ALLOCATOR.lock().used())
}
