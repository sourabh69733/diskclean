//! Reads what drivers publish in the I/O Registry, as `ioreg` shows it, but
//! without starting a program each time.

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};

type Cf = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(x: Cf);
    fn CFGetTypeID(x: Cf) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFStringCreateWithCString(alloc: Cf, s: *const c_char, encoding: u32) -> Cf;
    fn CFStringGetCString(s: Cf, out: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFNumberGetValue(n: Cf, kind: isize, out: *mut c_void) -> u8;
    fn CFDictionaryGetValue(d: Cf, key: Cf) -> Cf;
    fn CFArrayGetCount(a: Cf) -> isize;
    fn CFArrayGetValueAtIndex(a: Cf, i: isize) -> Cf;
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOServiceMatching(class: *const c_char) -> Cf;
    fn IOServiceGetMatchingServices(port: u32, matching: Cf, out: *mut u32) -> i32;
    fn IOIteratorNext(iter: u32) -> u32;
    fn IOObjectRelease(x: u32) -> i32;
    fn IORegistryEntryGetChildIterator(entry: u32, plane: *const c_char, out: *mut u32) -> i32;
    fn IORegistryEntryCreateCFProperty(entry: u32, key: Cf, alloc: Cf, options: u32) -> Cf;
}

const UTF8: u32 = 0x0800_0100;
const SINT64: isize = 4;

/// A Core Foundation object we have to release.
struct Owned(Cf);

impl Owned {
    fn string(s: &CStr) -> Option<Owned> {
        // SAFETY: a valid C string.
        let x = unsafe { CFStringCreateWithCString(std::ptr::null(), s.as_ptr(), UTF8) };
        (!x.is_null()).then(|| Owned(x))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: we own one reference to a non-null object.
        unsafe { CFRelease(self.0) };
    }
}

/// An entry or iterator of the registry that we have to release.
struct Entry(u32);

impl Drop for Entry {
    fn drop(&mut self) {
        // SAFETY: we own one reference.
        unsafe { IOObjectRelease(self.0) };
    }
}

impl Iterator for Entry {
    type Item = Entry;
    fn next(&mut self) -> Option<Entry> {
        // SAFETY: an iterator we own; every entry it gives is ours.
        let e = unsafe { IOIteratorNext(self.0) };
        (e != 0).then(|| Entry(e))
    }
}

impl Entry {
    fn get(&self, key: &Owned) -> Option<Owned> {
        // SAFETY: an entry we own and a CFString.
        let x = unsafe { IORegistryEntryCreateCFProperty(self.0, key.0, std::ptr::null(), 0) };
        (!x.is_null()).then(|| Owned(x))
    }

    fn children(&self) -> Option<Entry> {
        let mut out = 0;
        // SAFETY: an entry we own; writes one iterator, which is ours.
        (unsafe { IORegistryEntryGetChildIterator(self.0, c"IOService".as_ptr(), &mut out) } == 0 && out != 0).then(|| Entry(out))
    }
}

/// All drivers of a class.
fn services(class: &CStr) -> Option<Entry> {
    let mut out = 0;
    // SAFETY: the matching dictionary is released by the second call, which
    // writes one iterator that is ours.
    let r = unsafe { IOServiceGetMatchingServices(0, IOServiceMatching(class.as_ptr()), &mut out) };
    (r == 0 && out != 0).then(|| Entry(out))
}

/// `pid 430, WindowServer` -> 430.
fn pid(s: &str) -> Option<u32> {
    s.strip_prefix("pid ")?.split(',').next()?.trim().parse().ok()
}

/// GPU time so far of each process, in ns. None when no driver tells.
pub fn gpu_time() -> Option<HashMap<u32, u64>> {
    let (who, apps, time) = (Owned::string(c"IOUserClientCreator")?, Owned::string(c"AppUsage")?, Owned::string(c"accumulatedGPUTime")?);
    let mut m = HashMap::new();
    for client in services(c"IOAccelerator")?.filter_map(|gpu| gpu.children()).flatten() {
        let (Some(w), Some(list)) = (client.get(&who), client.get(&apps)) else { continue };
        let mut name = [0u8; 160];
        // SAFETY: every object is checked for its type before it is used as
        // that type, and is owned by `w` or `list`, which live until the end.
        unsafe {
            if CFGetTypeID(w.0) != CFStringGetTypeID() || CFGetTypeID(list.0) != CFArrayGetTypeID() {
                continue;
            }
            // A longer name does not fit; its pid comes first, but is lost too.
            if CFStringGetCString(w.0, name.as_mut_ptr().cast(), name.len() as isize, UTF8) == 0 {
                continue;
            }
            let Some(pid) = CStr::from_bytes_until_nul(&name).ok().and_then(|n| pid(&n.to_string_lossy())) else { continue };
            let sum = m.entry(pid).or_insert(0);
            for i in 0..CFArrayGetCount(list.0) {
                let d = CFArrayGetValueAtIndex(list.0, i);
                if d.is_null() || CFGetTypeID(d) != CFDictionaryGetTypeID() {
                    continue;
                }
                let n = CFDictionaryGetValue(d, time.0);
                let mut ns = 0i64;
                if !n.is_null() && CFGetTypeID(n) == CFNumberGetTypeID() && CFNumberGetValue(n, SINT64, (&raw mut ns).cast()) != 0 {
                    *sum += ns.max(0) as u64;
                }
            }
        }
    }
    (!m.is_empty()).then_some(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_opened_it() {
        assert_eq!(pid("pid 430, WindowServer"), Some(430));
        assert_eq!(pid("WindowServer"), None);
    }

    #[test]
    fn a_missing_entry_is_no_crash() {
        let mut all = services(c"IOAccelerator").into_iter().flatten();
        let key = Owned::string(c"no such thing").unwrap();
        assert!(all.next().is_none_or(|e| e.get(&key).is_none()));
        assert!(services(c"NoSuchClassAtAll").is_none_or(|mut s| s.next().is_none()));
    }

    #[test]
    fn the_same_times_as_ioreg() {
        let (Some(a), Some(b)) = (gpu_time(), crate::signs::ioreg_gpu()) else { return };
        let c = gpu_time().unwrap();
        // The clock only goes up: what `ioreg` says lies between two looks.
        let same = |p: &u32| a.get(p).zip(c.get(p)).is_none_or(|(x, y)| b.get(p).is_none_or(|t| x <= t && t <= y));
        let wrong: Vec<&u32> = b.keys().filter(|p| !same(p)).collect();
        // A client that closes takes its time with it.
        assert!(wrong.len() <= 2, "{wrong:?}");
        assert!(b.keys().filter(|p| a.contains_key(p)).count() * 10 >= b.len() * 9, "{} {}", a.len(), b.len());
    }
}
