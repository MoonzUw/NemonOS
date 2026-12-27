//! GDT própria com segmentos de usuário (ring 3) e TSS.
//!
//! O bootloader deixa uma GDT dele num endereço de identidade (parte baixa da memória),
//! sem segmentos de usuário. Para rodar programas do Linux em ring 3 precisamos de:
//! - segmentos de código/dados de usuário (na ordem que a instrução `sysret` exige);
//! - um TSS com a pilha do kernel usada quando uma interrupção chega em ring 3.

use x86_64::VirtAddr;
use x86_64::instructions::segmentation::{CS, DS, ES, SS, Segment};
use x86_64::instructions::tables::load_tss;
use x86_64::structures::gdt::{Descriptor, GlobalDescriptorTable, SegmentSelector};
use x86_64::structures::tss::TaskStateSegment;

/// Seletores fixos. `sysret` calcula os de usuário a partir de STAR:
/// SS = base + 8, CS = base + 16 (com base = KERNEL_DATA), por isso a ordem importa.
pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
pub const USER_DATA: u16 = 0x18 | 3;
pub const USER_CODE: u16 = 0x20 | 3;

/// Pilha do kernel usada ao entrar no kernel vindo de ring 3 (interrupções e syscalls).
const KSTACK_SIZE: usize = 256 * 1024;
#[repr(align(16))]
#[allow(dead_code)]
struct Stack([u8; KSTACK_SIZE]);
static mut KSTACK: Stack = Stack([0; KSTACK_SIZE]);

/// Pilha separada para o double fault (se a pilha normal estourar, ainda dá para avisar).
const DF_STACK_SIZE: usize = 16 * 1024;
static mut DF_STACK: Stack16 = Stack16([0; DF_STACK_SIZE]);
#[repr(align(16))]
#[allow(dead_code)]
struct Stack16([u8; DF_STACK_SIZE]);

pub const DOUBLE_FAULT_IST: u16 = 0;

static mut TSS: TaskStateSegment = TaskStateSegment::new();
static mut GDT: GlobalDescriptorTable = GlobalDescriptorTable::new();

/// Topo da pilha do kernel para entradas vindas de ring 3.
pub fn kernel_stack_top() -> u64 {
    let base = core::ptr::addr_of!(KSTACK) as u64;
    (base + KSTACK_SIZE as u64) & !0xF
}

pub fn init() {
    unsafe {
        let tss = &mut *core::ptr::addr_of_mut!(TSS);
        tss.privilege_stack_table[0] = VirtAddr::new(kernel_stack_top());
        let df_base = core::ptr::addr_of!(DF_STACK) as u64;
        tss.interrupt_stack_table[DOUBLE_FAULT_IST as usize] = VirtAddr::new((df_base + DF_STACK_SIZE as u64) & !0xF);

        let gdt = &mut *core::ptr::addr_of_mut!(GDT);
        let kc = gdt.append(Descriptor::kernel_code_segment());
        let kd = gdt.append(Descriptor::kernel_data_segment());
        let ud = gdt.append(Descriptor::user_data_segment());
        let uc = gdt.append(Descriptor::user_code_segment());
        let tss_sel = gdt.append(Descriptor::tss_segment(&*core::ptr::addr_of!(TSS)));
        assert_eq!(kc.0, KERNEL_CODE);
        assert_eq!(kd.0, KERNEL_DATA);
        assert_eq!(ud.0, USER_DATA);
        assert_eq!(uc.0, USER_CODE);

        (&*core::ptr::addr_of!(GDT)).load();
        CS::set_reg(kc);
        SS::set_reg(kd);
        DS::set_reg(SegmentSelector(0));
        ES::set_reg(SegmentSelector(0));
        load_tss(tss_sel);
    }
}
