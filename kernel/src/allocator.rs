use linked_list_allocator::LockedHeap;

const HEAP_SIZE: usize = 256 * 1024;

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
