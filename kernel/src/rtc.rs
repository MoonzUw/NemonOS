//! Relógio de tempo real (CMOS). Com `-rtc base=localtime` no QEMU ele mostra a hora local.

use x86_64::instructions::port::Port;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

fn cmos(reg: u8) -> u8 {
    unsafe {
        Port::<u8>::new(0x70).write(reg);
        Port::<u8>::new(0x71).read()
    }
}

fn updating() -> bool {
    cmos(0x0A) & 0x80 != 0
}

fn raw() -> [u8; 6] {
    for _ in 0..10_000 {
        if !updating() {
            break;
        }
        core::hint::spin_loop();
    }
    [cmos(0x00), cmos(0x02), cmos(0x04), cmos(0x07), cmos(0x08), cmos(0x09)]
}

fn bcd(v: u8) -> u8 {
    (v & 0x0F) + (v >> 4) * 10
}

pub fn now() -> DateTime {
    // Lê até duas leituras seguidas baterem (evita pegar o relógio mudando no meio).
    let mut a = raw();
    for _ in 0..5 {
        let b = raw();
        if a == b {
            break;
        }
        a = b;
    }
    let reg_b = cmos(0x0B);
    let [mut s, mut m, mut h, mut d, mut mo, mut y] = a;
    let pm = h & 0x80 != 0;
    h &= 0x7F;
    if reg_b & 0x04 == 0 {
        s = bcd(s);
        m = bcd(m);
        h = bcd(h);
        d = bcd(d);
        mo = bcd(mo);
        y = bcd(y);
    }
    if reg_b & 0x02 == 0 {
        // modo 12h
        h %= 12;
        if pm {
            h += 12;
        }
    }
    DateTime {
        year: 2000 + y as u16,
        month: mo,
        day: d,
        hour: h,
        minute: m,
        second: s,
    }
}
