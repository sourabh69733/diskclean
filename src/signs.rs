//! Small signs of life for the city: who uses the GPU, who plays sound, which
//! app is in front, and how warm the Mac is. Every source can fail on its own.

use crate::sys;
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(2);
const FORGET: Duration = Duration::from_secs(4);

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyDataSize(id: u32, at: *const Address, qs: u32, q: *const c_void, size: *mut u32) -> i32;
    fn AudioObjectGetPropertyData(id: u32, at: *const Address, qs: u32, q: *const c_void, size: *mut u32, out: *mut c_void) -> i32;
}

const fn code(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

/// Property of an audio object as numbers. Empty when there is none.
fn audio(id: u32, what: &[u8; 4]) -> Vec<u32> {
    let at = Address { selector: code(what), scope: code(b"glob"), element: 0 };
    let mut size = 0u32;
    // SAFETY: only writes the size.
    if unsafe { AudioObjectGetPropertyDataSize(id, &at, 0, std::ptr::null(), &mut size) } != 0 {
        return Vec::new();
    }
    let mut v = vec![0u32; (size as usize).div_ceil(4)];
    // SAFETY: `v` has room for `size` bytes.
    if unsafe { AudioObjectGetPropertyData(id, &at, 0, std::ptr::null(), &mut size, v.as_mut_ptr().cast()) } != 0 {
        return Vec::new();
    }
    v.truncate(size as usize / 4);
    v
}

/// Processes that play sound right now.
fn players() -> HashSet<u32> {
    let one = |id: u32, what| audio(id, what).first().copied().unwrap_or(0);
    // 1 is the audio system itself.
    audio(1, b"prs#").into_iter().filter(|o| one(*o, b"piro") != 0).map(|o| one(o, b"ppid")).filter(|p| *p != 0).collect()
}

/// GPU time so far of each process, in ns, from `ioreg`.
fn parse_gpu(out: &str) -> HashMap<u32, u64> {
    let mut m = HashMap::new();
    let mut used = 0;
    for l in out.lines() {
        if l.contains("+-o ") {
            used = 0;
        }
        if l.contains("\"AppUsage\"") {
            used = l.split("\"accumulatedGPUTime\"=").skip(1).filter_map(|x| x.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u64>().ok()).sum();
        }
        if let Some(pid) = l.split("\"IOUserClientCreator\" = \"pid ").nth(1).and_then(|x| x.split(',').next()?.parse::<u32>().ok()) {
            *m.entry(pid).or_insert(0) += used;
        }
    }
    m
}

/// The same from the program `ioreg`, which costs 30 times as much.
pub fn ioreg_gpu() -> Option<HashMap<u32, u64>> {
    sys::run("ioreg", &["-c", "AGXDeviceUserClient", "-r", "-d1", "-l", "-w0"], Duration::from_secs(3)).map(|o| parse_gpu(&o))
}

pub fn gpu_time() -> HashMap<u32, u64> {
    crate::registry::gpu_time().or_else(ioreg_gpu).unwrap_or_default()
}

/// 0 fine, 1 warm, 2 hot, 3 critical: how much macOS slows the Mac down.
pub fn heat() -> u8 {
    let p = objc2_foundation::NSProcessInfo::processInfo();
    p.thermalState().0.clamp(0, 3) as u8
}

/// True when motion is turned off in the settings of macOS (Accessibility).
pub fn calm() -> bool {
    let w = objc2_app_kit::NSWorkspace::sharedWorkspace();
    // SAFETY: a property of NSWorkspace that takes nothing and gives a BOOL.
    unsafe { objc2::msg_send![&*w, accessibilityDisplayShouldReduceMotion] }
}

/// Process of the app in front. Only from the main thread.
pub fn front() -> Option<u32> {
    let a = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()?;
    u32::try_from(a.processIdentifier()).ok()
}

#[derive(Clone, Default, Debug)]
pub struct Signs {
    /// Share of the GPU's time, 0 to 1.
    pub gpu: HashMap<u32, f32>,
    pub sound: HashSet<u32>,
    pub heat: u8,
}

#[derive(Default)]
struct State {
    signs: Signs,
    asked: Option<Instant>,
    running: bool,
}

#[derive(Default)]
pub struct Feed {
    state: Arc<Mutex<State>>,
}

impl Feed {
    /// Called on every frame of a view that shows the signs.
    pub fn keep(&self, ctx: &egui::Context) -> Signs {
        let mut s = self.state.lock().unwrap();
        s.asked = Some(Instant::now());
        if !s.running {
            s.running = true;
            let (state, ctx) = (Arc::clone(&self.state), ctx.clone());
            sys::thread("signs", move || run(&state, &ctx));
        }
        s.signs.clone()
    }
}

fn run(state: &Mutex<State>, ctx: &egui::Context) {
    let mut old: Option<(HashMap<u32, u64>, Instant)> = None;
    loop {
        let (gpu, at) = (gpu_time(), Instant::now());
        let shares = old.as_ref().map(|(o, t)| {
            let ns = at.duration_since(*t).as_nanos().max(1) as f32;
            // Below half a percent is not worth a sign.
            gpu.iter().filter_map(|(p, n)| Some((*p, n.checked_sub(*o.get(p)?)? as f32 / ns))).filter(|x| x.1 > 0.005).collect()
        });
        old = Some((gpu, at));
        let signs = Signs { gpu: shares.unwrap_or_default(), sound: players(), heat: heat() };
        {
            let mut s = state.lock().unwrap();
            if s.asked.is_none_or(|t| t.elapsed() > FORGET) {
                s.running = false;
                return;
            }
            let rough = |s: &Signs| {
                let mut g: Vec<(u32, u32)> = s.gpu.iter().map(|(p, x)| (*p, (x * 10.0) as u32)).collect();
                g.sort_unstable();
                let mut a: Vec<u32> = s.sound.iter().copied().collect();
                a.sort_unstable();
                (g, a, s.heat)
            };
            let new = rough(&s.signs) != rough(&signs);
            s.signs = signs;
            if new {
                ctx.request_repaint_after(sys::SOON);
            }
        }
        std::thread::sleep(EVERY.saturating_sub(at.elapsed()));
    }
}

/// Picture of a program or app, `side` dots wide, as RGBA. Main thread only.
pub fn icon(path: &str, side: usize) -> Option<Vec<u8>> {
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageRep, NSCompositingOperation, NSGraphicsContext, NSWorkspace};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    let img = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(path));
    let mut px = vec![0u8; side * side * 4];
    let mut plane = px.as_mut_ptr();
    let n = side as isize;
    // SAFETY: one plane of side * side * 4 bytes that outlives the drawing.
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            &mut plane,
            n,
            n,
            8,
            4,
            true,
            false,
            objc2_app_kit::NSDeviceRGBColorSpace,
            n * 4,
            32,
        )
    }?;
    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&ctx));
    let all = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(side as f64, side as f64));
    img.drawInRect_fromRect_operation_fraction(all, NSRect::ZERO, NSCompositingOperation::Copy, 1.0);
    ctx.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();
    drop((ctx, rep));
    // Undo the multiplication with alpha.
    for p in px.chunks_mut(4).filter(|p| p[3] > 0) {
        let a = p[3] as u32;
        for c in &mut p[..3] {
            *c = (*c as u32 * 255 / a).min(255) as u8;
        }
    }
    px.chunks(4).any(|p| p[3] > 0).then_some(px)
}

/// The color people know an app by: the average of its picture, colorful dots
/// first. 0 to 1, as on screen.
pub fn icon_color(px: &[u8]) -> [f32; 3] {
    let (mut sum, mut all) = ([0.0f32; 3], 0.0001);
    for p in px.chunks(4).filter(|p| p[3] > 128) {
        let c = [p[0], p[1], p[2]].map(|x| x as f32 / 255.0);
        let (lo, hi) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
        let k = 0.02 + (hi - lo) * hi;
        all += k;
        for i in 0..3 {
            sum[i] += c[i] * k;
        }
    }
    sum.map(|x| x / all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_time_is_added_up_per_process() {
        let m = parse_gpu(include_str!("testdata/ioreg_gpu.txt"));
        assert_eq!(m.get(&439), Some(&2_422_157_209_375u64), "two clients");
        assert_eq!(m.get(&717), Some(&0));
        assert_eq!(m.get(&900), Some(&16_608_291));
        assert!(parse_gpu("").is_empty());
    }

    #[test]
    fn sources_answer_or_stay_quiet() {
        assert!(heat() <= 3);
        assert!(players().len() < 1000);
        assert!(audio(1, b"????").is_empty());
    }

    #[test]
    fn apps_have_a_picture_and_a_color() {
        let px = icon("/System/Library/CoreServices/Finder.app", 64).unwrap();
        assert_eq!(px.len(), 64 * 64 * 4);
        let c = icon_color(&px);
        assert!(c[2] > c[0], "the Finder is blue: {c:?}");
    }
}
