// Screenshot: Win+Shift+S freezes the screen, dims it and lets you drag a rectangle; letting go copies that
// part to the clipboard. Each window whose top right corner shows carries a round badge, a window that turns
// into a flashing camera and back: hovering it opens it into a pill with the window's own icon and name while a
// faint blue scan spreads over the window from it; clicking it takes that window alone, drawn by itself (what
// lies over it stays out).
//
// The parts of the windows (a list, a picture, a document, a panel) are found through UI Automation on a thread
// of its own, at a low priority, as the overlay opens, within a time and node budget (an app that does not answer
// is given up on), a window at a time, the front one first. They show only while Ctrl is held: a faint wave runs
// out from the pointer and leaves a faint glow on their edges. Hovering one
// lifts its dimming in a soft reveal from the pointer (no blue: it is offered, not pushed) and a pill says a click takes it; dragging from it still
// draws a rectangle.
//
// Made to be cheap: one grab of the screen, and then only the rectangles that changed are
// redrawn (the dimmed rows computed from the grab, anti-aliased shapes and text on top) and blitted, a
// strip of rows at a time through one small buffer. The window
// fades in and out through the compositor, and everything is freed when it closes. The look follows the
// capsule: pure black pills, the same top margin, springy entrances.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicPtr, AtomicU32, Ordering::*};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardSequenceNumber, OpenClipboard};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::CF_DIB;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::FClamp;
use crate::gfx::{cov, rrect, sstep};
use crate::hook::WM_APP_SNIP_DONE;
use crate::text::{raster, TextBmp, TEXT_R};

/// The overlay is up (the keyboard hook then turns Esc into a cancel).
pub static ACTIVE: AtomicBool = AtomicBool::new(false);
static OVERLAY: AtomicIsize = AtomicIsize::new(0); // its window, for the keyboard hook's thread

const CLASS: PCWSTR = w!("RustKnobSnip");
const T_FADE: usize = 1; // window opacity in / out
const WM_SNIP_FRAME: u32 = WM_APP + 60; // one animation frame (pills, handles, the thumbnail's flight), on the vblank
const FADE_STEPS: f32 = 7.0; // frames of the fade in / out
const MIN_SIDE: i32 = 4; // a smaller drag counts as a mis-click
const STRIP_H: i32 = 128; // rows drawn at once
const WHITE: [f32; 3] = [255.0, 255.0, 255.0];
const BLACK: [f32; 3] = [0.0, 0.0, 0.0];
const BLUE: [f32; 3] = [10.0, 132.0, 255.0];
const SNAP_MIN: i32 = 48; // smaller windows get no badge
const BADGE_R: f32 = 15.0; // the badge's radius, logical px (grown with the screen, see `bscale`)
const BADGE_IN: f32 = 10.0; // its gap to the window's top and right edges
const ICON_PX: f32 = 16.0; // the icon in it
const LOOP_S: f32 = 3.6; // the badge's window -> camera -> window loop
const SCAN_IN_S: f32 = 0.48; // the blue spreading over a window
const SCAN_OUT_S: f32 = 0.22; // and drawing back
const SCAN_BAND: f32 = 90.0; // the bright wake behind the scan's front, logical px
const SCAN_BASE: f32 = 0.045; // the blue left over the window: a faint veil
const SCAN_WAKE: f32 = 0.07; // a little more of it just behind the front
const SCAN_FRONT: f32 = 0.10; // the front itself, a thin line
const GLYPHS: &str = "0123456789 ×"; // all the size label needs
const WM_SNIP_PARTS: u32 = WM_APP + 61; // more of the windows' parts were found (wparam: the search's generation)
const WM_SNIP_CTRL: u32 = WM_APP + 62; // Ctrl went down (wparam 1) or up (0)
const PART_WINDOWS: usize = 6; // the front windows whose parts are looked for
const PART_DEPTH: usize = 7; // levels down each window's tree (a level as big as the window does not count)
const PART_LEVELS: usize = 24; // levels in all: Chromium apps nest ten window-sized panes before their parts
const PART_NODES: usize = 450; // elements looked at in one window
const PART_MAX: usize = 40; // parts kept in all
const PART_TIME: Duration = Duration::from_millis(700); // the whole search
const PART_MIN: f32 = 72.0; // a part's shorter side at least (logical px; its height two thirds of it)
const GLOW_S: f32 = 0.7; // the wave that brings the parts' glow, across the screen
const SOFT_FRONT: f32 = 0.05; // a hovered part: the reveal's front, white
const SOFT_LINE: f32 = 0.16; // and its edge once revealed
const GLOW_LINE: f32 = 0.06; // the glow at rest: a faint edge
const GLOW_IN: f32 = 0.025; // and a fainter haze just inside it
const GLOW_FRONT: f32 = 0.16; // the wave's front where it crosses an edge

type Rect = (i32, i32, i32, i32); // x0, y0, x1, y1 (end exclusive)

/// A window on the screen as it was grabbed.
struct Win {
    hwnd: isize,
    rect: Rect,
    title: String,
    icon: Vec<u32>,              // premultiplied ARGB, ICON_PX scaled square; empty: none found
    badge: Option<(f32, f32)>,   // the badge's center, when the window's top right corner shows
    label: Option<TextBmp>,      // its pill's text, made on the first hover
    open: f32,                   // the badge: 0 = a circle, 1 = the full pill
}

/// A part of a window (UI Automation element) that a click takes; `win` indexes the windows.
struct Part {
    win: usize,
    rect: Rect,
}

/// The blue spreading over a window from a point (its badge, or its top right corner), or drawing back to it.
#[derive(Clone, Copy)]
struct Scan {
    win: Rect,
    origin: (f32, f32),
    reach: f32, // the radius that covers all of the window, wake included
    t: f32,     // 0..1 along the spread
    out: bool,  // drawing back
    drawn: f32, // the radius last drawn
    soft: bool, // a part: the dimming lifts, no blue (a part is offered, not pushed)
}

impl Scan {
    fn radius(&self) -> f32 {
        // fast out of the corner, gliding to a stop; drawing back, it speeds up into the corner
        self.reach * if self.out { self.t * self.t * (3.0 - 2.0 * self.t) } else { 1.0 - (1.0 - self.t).powi(4) }
    }
}

/// A 32-bit top-down DIB with a memory DC: pixels can be read and written directly.
struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    px: *mut u32,
    len: usize,
}

impl Surface {
    unsafe fn new(w: i32, h: i32) -> Option<Surface> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let mut bits = std::ptr::null_mut();
        let Ok(bmp) = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(dc); // a big virtual screen can run out of memory here
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bmp);
        Some(Surface { dc, bmp, old, px: bits as *mut u32, len: (w * h) as usize })
    }

    /// The DIB's memory is owned by the OS bitmap, not by this struct, so a shared handle may write it.
    #[allow(clippy::mut_from_ref)]
    fn pixels(&self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.px, self.len) }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp);
            let _ = DeleteDC(self.dc);
        }
    }
}

/// The copied part on its way to the capsule.
#[derive(Clone, Copy)]
struct Fly {
    from: Rect,
    t: f32,
    shown: Option<Rect>, // where it was drawn last
    told: bool,          // the capsule has been asked to show its message
}

struct Snip {
    hwnd: HWND,
    main: isize, // the capsule's window, told when a screenshot was taken
    w: i32,
    h: i32,
    orig: Surface, // the screen as it was
    back: Surface, // one strip of the window, drawn and blitted, then reused
    strip_y: i32,  // the screen row the strip starts at
    sel: Option<Rect>,
    windows: Vec<Win>,   // the windows on screen as it was grabbed, the front one first
    hover: Option<usize>, // the window whose badge is under the pointer
    window_text: &'static str, // the pill's text, "{}" for the window's title
    icon_n: i32,         // the icons' side, device px
    glyphs_badge: [Option<TextBmp>; 2], // the badge's window and camera, from Windows' icon font
    bscale: f32,         // device px per logical unit for the badges: the DPI, grown on a tall screen
    snap: Option<Rect>,  // the window the selection takes instead of itself
    next_origin: Option<(f32, f32)>, // where the next scan starts, when not at a badge
    parts: Vec<Part>,    // the windows' parts, once found
    part: Option<usize>, // the part under the pointer
    part_p: f32,         // its pill: 0 = gone, 1 = in place
    part_text: Option<TextBmp>,
    parts_gen: u32,      // the search this overlay waits for
    parts_on: bool,      // Ctrl is held: the parts glow and can be hovered
    glow_t: f32,         // seconds since the parts came (their wave)
    glow_origin: (f32, f32),
    scan: Option<Scan>,  // the blue over it
    scan_out: Option<Scan>, // the blue leaving the window snapped before
    clock: f32,          // seconds the overlay has been up: the badges' loop
    loop_drawn: (f32, f32), // the loop's look (drawing, flash) last drawn: still in between changes
    skipped: bool,       // the last frame gave way to input
    anchor: (i32, i32),
    dragging: bool,
    drawn: Option<Rect>, // area covered by the last selection decoration
    fade: f32,           // 0..1 window opacity
    leaving: bool,       // fading out after a copy or a cancel
    scale: f32,          // device px per logical unit
    glyphs: Vec<TextBmp>, // GLYPHS, for the size label
    hint: Option<TextBmp>,
    taken: (i32, i32),
    // animation state
    hint_p: f32,  // hint pill: 0 = gone, 1 = in place
    label_p: f32, // size label and corner handles of the current selection
    fly: Option<Fly>, // the copied part shrinking toward the capsule
    target: (f32, f32), // where the capsule's icon sits (overlay coordinates)
    origin: (i32, i32), // the virtual screen's top left: overlay (0, 0) on the screen
    last: Instant,
    pending: Vec<Rect>, // what has to be redrawn
}

static STATE: AtomicPtr<Snip> = AtomicPtr::new(std::ptr::null_mut());

fn snip() -> Option<&'static mut Snip> {
    unsafe { STATE.load(SeqCst).as_mut() }
}

/// Overshoots a little before settling: the entrance spring.
fn ease_out_back(t: f32) -> f32 {
    let (c1, t) = (1.70158f32, t.fclamp(0.0, 1.0) - 1.0);
    1.0 + (c1 + 1.0) * t.powi(3) + c1 * t * t
}

fn ease_in_out(t: f32) -> f32 {
    let t = t.fclamp(0.0, 1.0);
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.fclamp(0.0, 1.0)).powi(3)
}

// ---- start / finish --------------------------------------------------------

/// Grabs the screen and puts the selection overlay on top of it.
pub unsafe fn start(main: HWND, hint: &str, window_text: &'static str, part_text: &str) {
    if ACTIVE.swap(true, SeqCst) {
        return;
    }
    if !open(main.0 as isize, hint, window_text, part_text) {
        ACTIVE.store(false, SeqCst);
    }
}

unsafe fn open(main: isize, hint: &str, window_text: &'static str, part_text: &str) -> bool {
    let (vx, vy) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
    let (w, h) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
    if w <= 0 || h <= 0 {
        return false;
    }
    let (Some(orig), Some(back)) = (Surface::new(w, h), Surface::new(w, STRIP_H)) else { return false };

    let scale = (GetDpiForSystem() as f32 / 96.0).max(1.0);
    // the badges grow with the screen like the capsule's panels: 1.0 up to 1080 logical px tall, 1.33 at 1440
    let bscale = scale * (GetSystemMetrics(SM_CYSCREEN) as f32 / scale / 1080.0).fclamp(1.0, 1.6);
    let icon_n = (ICON_PX * bscale).round() as i32;
    let windows = windows_on_screen((vx, vy, w, h), bscale, icon_n);
    let screen = GetDC(None);
    let grabbed = BitBlt(orig.dc, 0, 0, w, h, screen, vx, vy, ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0));
    ReleaseDC(None, screen);
    if grabbed.is_err() {
        return false;
    }

    let hinst = GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(proc),
        hInstance: hinst,
        lpszClassName: CLASS,
        hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
        ..Default::default()
    };
    RegisterClassExW(&wc); // already registered the second time: fine
    // never takes the focus: the window you were in keeps it, and nothing jumps to the front afterwards
    let Ok(hwnd) = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        CLASS,
        w!("RustKnobSnip"),
        WS_POPUP,
        vx,
        vy,
        w,
        h,
        None,
        None,
        hinst,
        None,
    ) else {
        return false;
    };

    let mut cur = POINT::default();
    let _ = GetCursorPos(&mut cur);
    // the capsule opens at the top center of the monitor under the pointer, its icon a little left of center
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let mon = MonitorFromPoint(cur, MONITOR_DEFAULTTONEAREST);
    let _ = GetMonitorInfoW(mon, &mut mi);
    // the capsule is sized for its own monitor: with mixed scaling that is not the system's
    let (mut dpi, mut dpi_y) = (0, 0);
    let at = if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y).is_ok() { (dpi as f32 / 96.0).max(1.0) } else { scale };
    let cx = ((mi.rcMonitor.left + mi.rcMonitor.right) / 2 - vx) as f32 - 144.0 * at;
    let cy_target = (mi.rcMonitor.top - vy) as f32 + 48.0 * at;
    let glyphs = GLYPHS.chars().filter_map(|c| raster(&c.to_string(), -56, 700)).collect();
    let state = Box::new(Snip {
        hwnd,
        main,
        w,
        h,
        orig,
        back,
        strip_y: 0,
        sel: None,
        windows,
        hover: None,
        window_text,
        icon_n,
        glyphs_badge: badge_glyphs(icon_n),
        bscale,
        snap: None,
        next_origin: None,
        parts: Vec::new(),
        part: None,
        part_p: 0.0,
        part_text: raster(part_text, -50, 600),
        parts_gen: 0,
        parts_on: false,
        glow_t: GLOW_S + 1.0,
        glow_origin: (0.0, 0.0),
        scan: None,
        scan_out: None,
        clock: 0.0,
        loop_drawn: (-1.0, -1.0),
        skipped: false,
        anchor: (0, 0),
        dragging: false,
        drawn: None,
        fade: 0.0,
        leaving: false,
        scale,
        glyphs,
        hint: raster(hint, -52, 700),
        taken: (0, 0),
        hint_p: 0.0,
        label_p: 0.0,
        fly: None,
        target: (cx, cy_target),
        origin: (vx, vy),
        last: Instant::now(),
        pending: Vec::new(),
    });
    STATE.store(Box::into_raw(state), SeqCst);
    OVERLAY.store(hwnd.0 as isize, SeqCst);
    let s = snip().unwrap();

    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
    let _ = SetWindowPos(hwnd, HWND_TOPMOST, vx, vy, w, h, SWP_SHOWWINDOW | SWP_NOACTIVATE);
    s.draw((0, 0, w, h)); // fully transparent for now: the fade-in starts after this
    SetTimer(hwnd, T_FADE, 12, None);
    s.kick();
    let wins = s.windows.iter().take(PART_WINDOWS).map(|w| (w.hwnd, w.rect)).collect();
    s.parts_gen = find_parts(hwnd, wins, (vx, vy), scale);
    true
}

/// From the keyboard hook: Ctrl down or up while the overlay is up.
pub fn ctrl(down: bool) {
    let to = OVERLAY.load(SeqCst);
    if to != 0 {
        let _ = unsafe { PostMessageW(HWND(to as _), WM_SNIP_CTRL, WPARAM(down as usize), LPARAM(0)) };
    }
}

/// The overlay's window while it is up.
pub fn window() -> Option<HWND> {
    snip().map(|s| s.hwnd)
}

/// Escape / right click.
pub fn cancel() {
    if let Some(s) = snip() {
        s.leave();
    }
}

unsafe fn close() {
    let p = STATE.swap(std::ptr::null_mut(), SeqCst);
    if p.is_null() {
        return;
    }
    let s = Box::from_raw(p);
    OVERLAY.store(0, SeqCst);
    let (main, taken) = (s.main, s.taken);
    let _ = KillTimer(s.hwnd, T_FADE);
    PARTS_GEN.fetch_add(1, AcqRel); // a search still running is not waited for
    beat_stop();
    let _ = DestroyWindow(s.hwnd);
    SetCursor(LoadCursorW(None, IDC_ARROW).unwrap_or_default()); // not the crosshair
    drop(s); // frees the screen grab
    ACTIVE.store(false, SeqCst);
    crate::island::trim_memory(); // and gives the pages back right away
    if taken.0 > 0 {
        tell_done(main, taken);
    }
}

/// Tells the capsule a screenshot of `taken` (width, height) is on the clipboard.
unsafe fn tell_done(main: isize, taken: (i32, i32)) {
    let _ = PostMessageW(HWND(main as _), WM_APP_SNIP_DONE, WPARAM(taken.0 as usize), LPARAM(taken.1 as isize));
}

// ---- window ----------------------------------------------------------------

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(s) = snip() else { return DefWindowProcW(hwnd, msg, wp, lp) };
    let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
    match msg {
        WM_LBUTTONDOWN if !s.leaving && s.fly.is_none() && s.hover.is_some() => {
            let r = s.windows[s.hover.unwrap()].rect;
            s.hover = None;
            s.take_window(r); // the badge: the whole window
        }
        // on a part too: a click takes it (at the button's release), a drag draws a rectangle as anywhere
        WM_LBUTTONDOWN if !s.leaving && s.fly.is_none() => {
            SetCapture(hwnd);
            s.anchor = (x.clamp(0, s.w - 1), y.clamp(0, s.h - 1));
            s.dragging = true;
        }
        WM_MOUSEMOVE if s.dragging => s.drag_to(x, y),
        WM_MOUSEMOVE if !s.leaving && s.fly.is_none() && s.sel.is_none() => s.hover_at(x, y),
        WM_LBUTTONUP if s.dragging => {
            let _ = ReleaseCapture();
            s.dragging = false;
            match (s.snap, s.sel.filter(|r| r.2 - r.0 >= MIN_SIDE && r.3 - r.1 >= MIN_SIDE)) {
                (Some(win), _) => s.take_window(win),
                (None, Some(r)) => s.copy(r),
                (None, None) => s.set_selection(None), // a click: start over
            }
        }
        WM_RBUTTONDOWN => s.leave(),
        WM_KEYDOWN if wp.0 == VK_ESC => s.leave(),
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(None, if s.hover.is_some() || s.part.is_some() { IDC_HAND } else { IDC_CROSS }).unwrap_or_default());
            return LRESULT(1);
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let r = ps.rcPaint;
            s.draw((r.left, r.top, r.right, r.bottom));
            let _ = EndPaint(hwnd, &ps);
        }
        WM_TIMER if wp.0 == T_FADE => {
            s.fade = (s.fade + if s.leaving { -1.0 } else { 1.0 } / FADE_STEPS).fclamp(0.0, 1.0);
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), (ease_out(s.fade) * 255.0) as u8, LWA_ALPHA);
            if s.leaving && s.fade <= 0.0 {
                close();
            } else if !s.leaving && s.fade >= 1.0 {
                let _ = KillTimer(hwnd, T_FADE);
            }
        }
        WM_SNIP_PARTS => s.parts_came(wp.0 as u32),
        WM_SNIP_CTRL => s.set_parts_on(wp.0 != 0),
        WM_SNIP_FRAME => {
            BEAT_PENDING.store(false, Release);
            // a frame message would come before the mouse every time (posted messages go first): with input
            // waiting, one frame lets it through, so a drag or a hover never lags behind the animations
            let waiting = (GetQueueStatus(QS_MOUSE | QS_KEY) >> 16) != 0;
            if waiting && !s.skipped {
                s.skipped = true;
            } else {
                s.skipped = false;
                s.animate();
            }
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

const VK_ESC: usize = 0x1B;

// ---- selection and animation -----------------------------------------------

impl Snip {
    fn kick(&self) {
        beat_start(self.hwnd);
    }

    fn leave(&mut self) {
        if self.leaving {
            return;
        }
        self.land(); // a flight in progress ends here
        self.leaving = true;
        unsafe {
            let _ = ReleaseCapture();
            SetTimer(self.hwnd, T_FADE, 12, None);
        }
        self.kick();
    }

    fn drag_to(&mut self, x: i32, y: i32) {
        let (x, y) = (x.clamp(0, self.w - 1), y.clamp(0, self.h - 1));
        let sel = (self.anchor.0.min(x), self.anchor.1.min(y), self.anchor.0.max(x) + 1, self.anchor.1.max(y) + 1);
        if self.sel != Some(sel) {
            if self.sel.is_none() && self.part.is_some() {
                if (x - self.anchor.0).abs() < MIN_SIDE && (y - self.anchor.1).abs() < MIN_SIDE {
                    return; // still a click on the part
                }
                self.set_part(None); // a drag after all: the part lets go
                self.set_snap(None);
            }
            if self.sel.is_none() {
                self.parts_dirty(); // their glow goes while you drag
                self.label_p = 0.0; // a new selection: its label and handles pop in
                self.badges_dirty(); // the badges step aside while you drag
                self.kick();
            }
            self.set_selection(Some(sel));
        }
    }

    /// The pointer moved with nothing selected: a badge under it opens and its window turns blue.
    fn hover_at(&mut self, x: i32, y: i32) {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let at = (0..self.windows.len()).find(|&i| {
            self.badge_shape(i).is_some_and(|(l, t, r, b)| rrect(px - (l + r) / 2.0, py - (t + b) / 2.0, (r - l) / 2.0, (b - t) / 2.0, (b - t) / 2.0) <= 0.0)
        });
        let part = if at.is_none() { self.part_at(x, y) } else { None };
        if at == self.hover && part == self.part {
            return;
        }
        self.hover = at;
        if part != self.part {
            self.set_part(part);
            if part.is_some() {
                self.next_origin = Some((px, py)); // its scan starts under the pointer
            }
        }
        if let Some(w) = at.map(|i| &mut self.windows[i]).filter(|w| w.label.is_none()) {
            let title: String = if w.title.chars().count() > 40 { w.title.chars().take(39).chain(['…']).collect() } else { w.title.clone() };
            w.label = raster(&self.window_text.replace("{}", &title), (-50.0 * self.bscale / self.scale) as i32, 600);
        }
        let old = self.drawn;
        self.set_snap(at.map(|i| self.windows[i].rect).or(part.map(|i| self.parts[i].rect)));
        let now = self.deco_rect();
        self.drawn = self.snap.map(|_| now);
        self.pending.push(old.map_or(now, |o| union(o, now)));
        self.pending.push(self.hint_dirty());
        self.badges_dirty();
        self.flush();
        self.kick();
    }

    /// The badge of window `i` as drawn now (x0, y0, x1, y1), if it has one.
    fn badge_shape(&self, i: usize) -> Option<(f32, f32, f32, f32)> {
        let w = &self.windows[i];
        let (cx, cy) = w.badge?;
        let (r, k) = (BADGE_R * self.bscale, self.bscale);
        let full = w.label.as_ref().map_or(2.0 * r, |t| 16.0 * k + t.size().0 * self.scale + 6.0 * k + 2.0 * r);
        // a spring: it opens a little past its width and settles; it closes straight
        let e = if self.hover == Some(i) { ease_out_spring(w.open) } else { ease_out(w.open) };
        let width = (2.0 * r + (full - 2.0 * r) * e).max(2.0 * r);
        Some((cx + r - width, cy - r, cx + r, cy + r))
    }

    /// Where badge `i` may be drawn, opened all the way, shadow and flash included.
    fn badge_dirty(&self, i: usize) -> Option<Rect> {
        let w = &self.windows[i];
        let (cx, cy) = w.badge?;
        let (r, m) = (BADGE_R * self.bscale, 22.0 * self.bscale);
        let full = w.label.as_ref().map_or(2.0 * r, |t| 30.0 * self.bscale + t.size().0 * self.scale + 2.0 * r);
        Some(((cx + r - full - m) as i32, (cy - r - m) as i32, (cx + r + m).ceil() as i32, (cy + r + m).ceil() as i32))
    }

    /// A closed badge with its flash: what its loop redraws.
    fn badge_core(&self, i: usize) -> Option<Rect> {
        let (cx, cy) = self.windows[i].badge?;
        let m = (BADGE_R + 22.0) * self.bscale;
        Some(((cx - m) as i32, (cy - m) as i32, (cx + m).ceil() as i32, (cy + m).ceil() as i32))
    }

    fn badges_dirty(&mut self) {
        for i in 0..self.windows.len() {
            if let Some(r) = self.badge_dirty(i) {
                self.pending.push(r);
            }
        }
    }

    /// A badge: a black circle with a window that turns into a camera (its flash going off) and back; hovered,
    /// a pill with the window's own icon and the text.
    fn badge(&self, i: usize, d: Rect) {
        let Some((l, t, r, b)) = self.badge_shape(i) else { return };
        let w = &self.windows[i];
        let k = self.bscale;
        let rad = (b - t) / 2.0;
        let (cx, cy) = (r - rad, (t + b) / 2.0);
        let hover = ease_out((w.open * 1.6).min(1.0)); // the icon swaps early in the opening
        let (glyph, flash) = loop_at(self.clock); // every badge in step: one look, not a crowd
        let flash = flash * (1.0 - hover);
        // the flash: a soft white bloom around the circle
        if flash > 0.0 {
            let reach = rad + 18.0 * k;
            let area = ((cx - reach) as i32, (cy - reach) as i32, (cx + reach).ceil() as i32, (cy + reach).ceil() as i32);
            self.each_px(area, d, |px, x, y| {
                let dist = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
                let grow = rad + 14.0 * k * (1.0 - flash);
                mix(px, WHITE, (1.0 - sstep(rad - 2.0, grow + 6.0 * k, dist)) * flash * 0.45);
            });
        }
        self.pill((l as i32, t as i32, r.ceil() as i32, b.ceil() as i32), d, 1.0);
        if let Some(text) = w.label.as_ref().filter(|_| w.open > 0.2) {
            let a = ease_out((w.open - 0.2) / 0.8);
            let clip = (d.0.max(l as i32 + (8.0 * k) as i32), d.1, d.2.min((cx - rad) as i32), d.3);
            self.blit_text(text, l + 16.0 * k + (1.0 - a) * 10.0 * k, cy, clip, a);
        }
        // the window and the camera giving way to the app's icon as it opens
        if hover < 1.0 {
            let (shrink, fade) = (1.0 - 0.3 * hover, 1.0 - hover);
            if glyph < 1.0 {
                // the window shrinks away as the camera springs in, a little big, and settles
                self.badge_glyph(0, cx, cy, shrink * (1.0 - 0.3 * glyph), fade * (1.0 - glyph), d);
            }
            if glyph > 0.0 {
                self.badge_glyph(1, cx, cy, shrink * (0.7 + 0.3 * ease_out_back(glyph)), fade * glyph * (1.0 + 0.4 * flash).min(1.0), d);
            }
        }
        if hover > 0.0 {
            let n = self.icon_n as f32;
            let size = n * (0.6 + 0.4 * ease_out_back(hover));
            if w.icon.is_empty() {
                self.badge_glyph(0, cx, cy, size / n, hover, d); // no icon of its own: the window
                return;
            }
            let (x0, y0) = (cx - size / 2.0, cy - size / 2.0);
            let area = (x0.floor() as i32, y0.floor() as i32, (x0 + size).ceil() as i32, (y0 + size).ceil() as i32);
            let m = self.icon_n;
            self.each_px(area, d, |px, x, y| {
                let (u, v) = (((x as f32 + 0.5 - x0) * n / size) as i32, ((y as f32 + 0.5 - y0) * n / size) as i32);
                if u < 0 || v < 0 || u >= m || v >= m {
                    return;
                }
                let p = w.icon[(v * m + u) as usize];
                let a = ((p >> 24) as f32 * hover) as u32;
                if a == 0 {
                    return;
                }
                let f = |shift: u32| {
                    let (dst, src) = ((*px >> shift) & 0xFF, ((p >> shift) & 0xFF) * a / 255);
                    ((dst * (255 - a)) / 255 + src).min(255) << shift
                };
                *px = f(16) | f(8) | f(0);
            });
        }
    }

    /// The badge's drawing `which` (0 = the window, 1 = the camera), white, centered on (cx, cy), `zoom` times
    /// its size, box filtered from the finer raster so its lines stay smooth.
    fn badge_glyph(&self, which: usize, cx: f32, cy: f32, zoom: f32, alpha: f32, d: Rect) {
        let Some(t) = self.glyphs_badge[which].as_ref().filter(|_| alpha > 0.0 && zoom > 0.05) else { return };
        let k = TEXT_R / zoom; // raster px per screen px
        let (w, h) = (t.w as f32 / k, t.h as f32 / k);
        let (x0, y0) = (cx - w / 2.0, cy - h / 2.0);
        let q = k * 0.25;
        self.each_px((x0.floor() as i32, y0.floor() as i32, (x0 + w).ceil() as i32, (y0 + h).ceil() as i32), d, |px, x, y| {
            let (u, v) = ((x as f32 + 0.5 - x0) * k, (y as f32 + 0.5 - y0) * k);
            let c = (t.sample(u - q, v - q) + t.sample(u + q, v - q) + t.sample(u - q, v + q) + t.sample(u + q, v + q)) * 0.25;
            mix(px, WHITE, c * alpha);
        });
    }

    /// Snaps to `snap` (or lets go): the blue spreads over the new window and draws back from the old one.
    fn set_snap(&mut self, snap: Option<Rect>) {
        if snap == self.snap {
            return;
        }
        if let Some(mut old) = self.scan.take() {
            old.out = true;
            old.t = old.t.min(1.0);
            if let Some(gone) = self.scan_out.replace(old) {
                self.pending.push(grow(gone.win, 4)); // a third one: gone at once
            }
        }
        if let Some(win) = snap {
            self.scan = match self.scan_out.filter(|o| o.win == win) {
                Some(mut back) => {
                    self.scan_out = None; // the same window again: the blue turns around
                    back.out = false;
                    // the same radius on the way out
                    let r = back.radius() / back.reach;
                    back.t = 1.0 - (1.0 - r).max(0.0).powf(0.25);
                    Some(back)
                }
                None => {
                    let badge = self.windows.iter().find(|w| w.rect == win).and_then(|w| w.badge);
                    let origin = self.next_origin.or(badge).unwrap_or((win.2 as f32 - 1.0, win.1 as f32));
                    let far = [(win.0, win.1), (win.2, win.1), (win.0, win.3), (win.2, win.3)]
                        .iter()
                        .map(|&(x, y)| (x as f32 - origin.0).hypot(y as f32 - origin.1))
                        .fold(0.0f32, f32::max);
                    let soft = self.next_origin.is_some();
                    Some(Scan { win, origin, reach: far + SCAN_BAND * self.bscale + 4.0, t: 0.0, out: false, drawn: 0.0, soft })
                }
            };
        }
        self.snap = snap;
        self.next_origin = None;
        self.kick();
    }

    /// The rows of `scan`'s window whose look depends on the radius between `r0` and `r1`, as strips.
    fn scan_dirty(&mut self, scan: &Scan, r0: f32, r1: f32) {
        let band = SCAN_BAND * self.bscale;
        let (lo, hi) = ((r0.min(r1) - band - 2.0).max(0.0), r0.max(r1) + 3.0);
        let win = grow(scan.win, 4);
        let (ox, oy) = scan.origin;
        let mut y = win.1;
        while y < win.3 {
            let y1 = (y + 24).min(win.3);
            // the nearest and farthest rows of the strip from the origin
            let (near, far) = if (oy as i32) < y { (y as f32 - oy, y1 as f32 - oy) } else if (oy as i32) >= y1 { (oy - y1 as f32, oy - y as f32) } else { (0.0, (oy - y as f32).max(y1 as f32 - oy)) };
            if near <= hi {
                let outer = (hi * hi - near * near).max(0.0).sqrt();
                let inner = (lo * lo - far * far).max(0.0).sqrt();
                for (a, b) in [(ox - outer, ox - inner), (ox + inner, ox + outer)] {
                    let (a, b) = ((a.floor() as i32).max(win.0), (b.ceil() as i32 + 1).min(win.2));
                    if a < b {
                        self.pending.push((a, y, b, y1));
                    }
                }
            }
            y = y1;
        }
    }

    /// The scan over row `y` of the strip line `line` (screen pixels `from`, already dimmed in `line`).
    #[inline]
    fn scan_row(&self, scan: &Scan, y: i32, d: Rect, line: &mut [u32], from: &[u32]) {
        let win = scan.win;
        if y < win.1 || y >= win.3 {
            return;
        }
        let (r, band) = (scan.radius(), SCAN_BAND * self.bscale);
        let (ox, oy) = scan.origin;
        let dy = y as f32 + 0.5 - oy;
        if dy.abs() > r + 1.0 {
            return;
        }
        let (x0, x1) = (win.0.max(d.0), win.2.min(d.2));
        let settled = if r - band > dy.abs() { ((r - band).powi(2) - dy * dy).sqrt() } else { -1.0 };
        let edge = (r * r - dy * dy).max(0.0).sqrt() + 1.0;
        let base = (SCAN_BASE * 256.0) as u32;
        // inside the wake's end every pixel is the same blue: a straight run
        let (sa, sb) = ((ox - settled).ceil() as i32, (ox + settled).floor() as i32);
        let (ea, eb) = ((ox - edge).floor() as i32, (ox + edge).ceil() as i32);
        for x in x0.max(ea)..x1.min(eb) {
            let i = x as usize;
            if x >= sa && x < sb {
                line[i] = if scan.soft { from[i] } else { tinted(from[i], base) };
                continue;
            }
            let dist = (x as f32 + 0.5 - ox).hypot(dy);
            let behind = r - dist; // how far behind the front
            if behind < -1.0 {
                continue;
            }
            let wake = (1.0 - behind / band).max(0.0);
            let a = SCAN_BASE + SCAN_WAKE * wake * wake + SCAN_FRONT * (1.0 - behind / (2.5 * self.bscale)).max(0.0);
            let lit = if scan.soft {
                // a part: the screen as it is, the front a faint white line
                blend(from[i], 0x00FF_FFFF, ((1.0 - behind / (2.5 * self.bscale)).max(0.0) * SOFT_FRONT * 256.0) as u32)
            } else {
                tinted(from[i], (a.min(1.0) * 256.0) as u32)
            };
            line[i] = if behind >= 0.0 { lit } else { blend(line[i], lit, ((behind + 1.0) * 256.0) as u32) };
        }
    }

    /// What letting go would take: the snapped window, else the rectangle.
    fn shown(&self) -> Option<Rect> {
        self.snap.or(self.sel)
    }

    /// Redraws just the part of the screen the change touches.
    fn set_selection(&mut self, sel: Option<Rect>) {
        let old = self.drawn;
        if sel.is_none() != self.sel.is_none() {
            self.parts_dirty(); // their glow shows only with nothing selected
        }
        self.sel = sel;
        if sel.is_none() {
            self.set_snap(None);
        }
        let now = self.deco_rect();
        self.drawn = sel.map(|_| now);
        // snapped, the drag itself is not drawn: while the snap and its label stay, there is nothing to redraw
        // (a whole window each mouse move otherwise)
        if self.snap.is_none() || old != self.drawn {
            self.pending.push(old.map_or(now, |o| union(o, now)));
        }
        if sel.is_none() {
            self.pending.push(self.hint_dirty());
            self.kick(); // the hint comes back
        }
        self.flush();
    }

    /// One animation frame: the hint pill, the label and handles, the flash.
    fn animate(&mut self) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.05);
        self.last = now;
        let mut busy = false;

        let want = if self.shown().is_none() && !self.leaving && self.fly.is_none() { 1.0 } else { 0.0 };
        if self.hint_p != want {
            self.hint_p = if want > self.hint_p { (self.hint_p + dt / 0.40).min(1.0) } else { (self.hint_p - dt / 0.14).max(0.0) };
            self.pending.push(self.hint_dirty());
            busy = true;
        }
        if self.sel.is_some() && self.label_p < 1.0 {
            self.label_p = (self.label_p + dt / 0.24).min(1.0);
            busy = true;
            if let Some(d) = self.drawn {
                self.pending.push(d);
            }
        }
        self.clock += dt;
        let badges_up = self.sel.is_none() && self.fly.is_none() && !self.leaving;
        // the loop holds still most of the time: the badges are redrawn only while their look changes
        let look = loop_at(self.clock);
        let looked = badges_up && look != self.loop_drawn;
        if looked {
            self.loop_drawn = look;
        }
        busy |= badges_up && self.windows.iter().any(|w| w.badge.is_some()); // the loop's clock runs on
        for i in 0..self.windows.len() {
            let want = if self.hover == Some(i) { 1.0 } else { 0.0 };
            let w = &mut self.windows[i];
            if w.open != want {
                w.open = if want > w.open { (w.open + dt / 0.34).min(1.0) } else { (w.open - dt / 0.18).max(0.0) };
                busy = true;
                if let Some(r) = self.badge_dirty(i) {
                    self.pending.push(r); // opening or closing: the whole pill
                }
            } else if looked && w.open == 0.0 {
                if let Some(r) = self.badge_core(i) {
                    self.pending.push(r); // a circle: just it and its flash
                }
            }
        }
        if self.part.is_some() && self.part_p < 1.0 {
            self.part_p = (self.part_p + dt / 0.30).min(1.0);
            busy = true;
            if let Some(r) = self.part_pill_dirty() {
                self.pending.push(r);
            }
        }
        if self.glow_t <= GLOW_S {
            self.glow_t += dt; // past GLOW_S: one last frame at rest
            busy = true;
            self.parts_dirty();
        }
        for out in [false, true] {
            let Some(mut scan) = (if out { self.scan_out } else { self.scan }) else { continue };
            busy = true;
            scan.t = if out { (scan.t - dt / SCAN_OUT_S).max(0.0) } else { (scan.t + dt / SCAN_IN_S).min(1.0) };
            let (r0, r1) = (scan.drawn, scan.radius());
            if r0 != r1 {
                self.scan_dirty(&scan, r0, r1);
            }
            scan.drawn = r1;
            let done = out && scan.t <= 0.0;
            if out {
                self.scan_out = (!done).then_some(scan);
            } else {
                self.scan = Some(scan);
            }
        }
        if let Some(mut f) = self.fly {
            busy = true;
            f.t = (f.t + dt / 0.46).min(1.0);
            let now = self.fly_rect(&f);
            self.pending.push(f.shown.map_or(now, |o| union(o, now)));
            f.shown = Some(now);
            let tell = !f.told && f.t > 0.82;
            f.told |= tell;
            self.fly = Some(f);
            if tell {
                self.announce(); // the capsule starts dropping as the thumbnail lands
            }
            if f.t >= 1.0 {
                self.land();
                self.leave();
            }
        }
        self.flush();
        if !busy {
            beat_stop();
        }
    }

    fn flush(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        if pending.is_empty() {
            return;
        }
        unsafe {
            let dc = GetDC(self.hwnd); // once for all of them
            for r in pending {
                self.draw_on(dc, r);
            }
            ReleaseDC(self.hwnd, dc);
        }
    }

    /// The thumbnail's center and size on its way: (cx, cy, w, h).
    fn fly_shape(&self, f: &Fly) -> (f32, f32, f32, f32) {
        let e = ease_in_out(f.t);
        let (fw, fh) = ((f.from.2 - f.from.0) as f32, (f.from.3 - f.from.1) as f32);
        let end = 46.0 * self.scale / fw.max(fh); // the longer side ends up this big
        let (fcx, fcy) = ((f.from.0 + f.from.2) as f32 / 2.0, (f.from.1 + f.from.3) as f32 / 2.0);
        (fcx + (self.target.0 - fcx) * e, fcy + (self.target.1 - fcy) * e, fw + (fw * end - fw) * e, fh + (fh * end - fh) * e)
    }

    /// The thumbnail's current rectangle, with its shadow reach.
    fn fly_rect(&self, f: &Fly) -> Rect {
        let (cx, cy, w, h) = self.fly_shape(f);
        let m = (14.0 * self.scale) as i32;
        ((cx - w / 2.0) as i32 - m, (cy - h / 2.0) as i32 - m, (cx + w / 2.0).ceil() as i32 + m, (cy + h / 2.0).ceil() as i32 + m)
    }

    /// Tells the capsule a screenshot is on the clipboard.
    fn announce(&mut self) {
        if self.taken.0 > 0 {
            unsafe { tell_done(self.main, self.taken) };
        }
        self.taken = (0, 0); // once
    }

    /// The flight is over (or cut short): make sure the capsule was told, redraw without the thumbnail.
    fn land(&mut self) {
        if let Some(mut f) = self.fly.take() {
            if !f.told {
                f.told = true;
                self.announce();
            }
            if let Some(old) = f.shown {
                self.pending.push(old);
            }
            self.flush();
        }
    }

    /// Everything that is drawn for the current selection: border, handles, size label, shadows.
    fn deco_rect(&self) -> Rect {
        match self.shown() {
            Some(s) => {
                let l = self.label_rect(s);
                let m = (14.0 * self.scale) as i32;
                (s.0.min(l.0) - m, s.1.min(l.1) - m, s.2.max(l.2) + m, s.3.max(l.3) + m)
            }
            None => self.hint_dirty(),
        }
    }

    /// Draws `r` (clipped to the screen) strip by strip and puts each strip on the window.
    fn draw(&mut self, r: Rect) {
        unsafe {
            let dc = GetDC(self.hwnd);
            self.draw_on(dc, r);
            ReleaseDC(self.hwnd, dc);
        }
    }

    unsafe fn draw_on(&mut self, dc: HDC, r: Rect) {
        let r = (r.0.max(0), r.1.max(0), r.2.min(self.w), r.3.min(self.h));
        if r.0 >= r.2 || r.1 >= r.3 {
            return;
        }
        let mut y = r.1;
        while y < r.3 {
            let strip = (r.0, y, r.2, (y + STRIP_H).min(r.3));
            self.strip_y = y;
            self.render(strip);
            let _ = BitBlt(dc, strip.0, strip.1, strip.2 - strip.0, strip.3 - strip.1, self.back.dc, strip.0, 0, SRCCOPY);
            y = strip.3;
        }
    }

    // ---- drawing ------------------------------------------------------------

    fn render(&self, d: Rect) {
        let (w, back, orig, sy) = (self.w as usize, self.back.pixels(), self.orig.pixels(), self.strip_y);
        for y in d.1.max(0)..d.3.min(self.h) {
            let row = y as usize * w; // in the screen grab
            let out = (y - sy) as usize * w; // in the strip
            for (o, &p) in back[out + d.0 as usize..out + d.2 as usize].iter_mut().zip(&orig[row + d.0 as usize..row + d.2 as usize]) {
                *o = dimmed(p);
            }
            if let Some(s) = self.sel.filter(|s| self.snap.is_none() && y >= s.1 && y < s.3) {
                let (x0, x1) = (s.0.max(d.0), s.2.min(d.2));
                if x0 < x1 {
                    back[out + x0 as usize..out + x1 as usize].copy_from_slice(&orig[row + x0 as usize..row + x1 as usize]);
                }
            }
            // the blue: the window leaving first, then the one coming
            for scan in [self.scan_out, self.scan].iter().flatten() {
                self.scan_row(scan, y, d, &mut back[out..out + w], &orig[row..row + w]);
            }
        }
        match self.shown() {
            Some(s) => {
                match self.scan.filter(|_| self.snap.is_some()) {
                    Some(scan) => self.border_lit(&scan, d),
                    None => self.border(s, d, WHITE),
                }
                // a part gets no handles nor size: just its pill
                if !self.scan.is_some_and(|c| c.soft && self.snap.is_some()) {
                    self.handles(s, d);
                    let (r, alpha) = self.springy_pill(self.label_rect(s), self.label_p, 8.0, d);
                    let (x, cy) = (r.0 as f32 + 14.0 * self.scale, (r.1 + r.3) as f32 / 2.0);
                    self.glyph_text(&label_text(s), x, cy, d, alpha);
                }
            }
            None if self.fly.is_some() => self.thumbnail(d),
            None => {
                if let Some(h) = self.hint.as_ref().filter(|_| self.hint_p > 0.0) {
                    let (r, alpha) = self.springy_pill(self.hint_rect(), self.hint_p, -34.0, d);
                    self.blit_text(h, r.0 as f32 + 22.0 * self.scale, (r.1 + r.3) as f32 / 2.0, d, alpha);
                }
            }
        }
        if self.sel.is_none() && self.fly.is_none() {
            self.parts_glow(d);
            if let (Some(r), Some(t)) = (self.part_pill().filter(|_| self.part_p > 0.0), self.part_text.as_ref()) {
                let (r, alpha) = self.springy_pill(r, self.part_p, 12.0, d);
                self.blit_text(t, r.0 as f32 + 18.0 * self.scale, (r.1 + r.3) as f32 / 2.0, d, alpha);
            }
            // back to front: a badge in front covers one behind it
            for i in (0..self.windows.len()).rev() {
                if self.badge_dirty(i).is_some_and(|b| b.0 < d.2 && b.2 > d.0 && b.1 < d.3 && b.3 > d.1) {
                    self.badge(i, d);
                }
            }
        }
    }

    /// Runs `f` on each pixel of the strip inside both `area` and `d`, with its screen x and y.
    #[inline(always)]
    fn each_px(&self, area: Rect, d: Rect, mut f: impl FnMut(&mut u32, i32, i32)) {
        let (w, back, sy) = (self.w as usize, self.back.pixels(), self.strip_y);
        for y in area.1.max(d.1)..area.3.min(d.3) {
            let line = &mut back[(y - sy) as usize * w..];
            for x in area.0.max(d.0)..area.2.min(d.2) {
                f(&mut line[x as usize], x, y);
            }
        }
    }

    /// The copied part, scaled down (box filtered from the original), rounded, with a hairline and a shadow.
    fn thumbnail(&self, d: Rect) {
        let Some(f) = self.fly else { return };
        let (cx, cy, w, h) = self.fly_shape(&f);
        let (from, e) = (f.from, ease_in_out(f.t));
        let (fw, fh) = ((from.2 - from.0) as f32, (from.3 - from.1) as f32);
        let (rx, ry) = (cx - w / 2.0, cy - h / 2.0);
        let radius = (e * 10.0 * self.scale).min(w.min(h) / 2.0);
        let (hw, hh) = (w / 2.0, h / 2.0);
        let reach = (14.0 * self.scale) as i32;
        let (sx, sy) = (fw / w, fh / h); // source pixels per thumbnail pixel
        let (ww, back, orig, strip_y) = (self.w as usize, self.back.pixels(), self.orig.pixels(), self.strip_y);
        let (xa, xb) = (((rx as i32) - reach).max(d.0), ((rx + w).ceil() as i32 + reach).min(d.2));
        let (ya, yb) = (((ry as i32) - reach).max(d.1), ((ry + h).ceil() as i32 + reach).min(d.3));
        if xa >= xb || ya >= yb {
            return;
        }
        // the source columns (two per pixel: a 2 x 2 patch is averaged) under each pixel of this stretch
        let source = |at: f32, scale: f32, from: i32, max: i32| {
            [-0.25f32, 0.25].map(|o| ((at * scale + from as f32 + o * scale) as i32).clamp(0, max - 1) as usize)
        };
        let cols: Vec<[usize; 2]> = (xa..xb).map(|x| source(x as f32 + 0.5 - rx, sx, from.0, self.w)).collect();
        let (inner, r_in) = (hh - radius, radius - 1.5); // inside this, the pixel is all picture
        for y in ya..yb {
            let py = y as f32 + 0.5;
            let rows = source(py - ry, sy, from.1, self.h).map(|r| r * ww);
            let dy = (py - cy).abs();
            let half = if dy <= inner { hw - 1.5 } else if dy - inner < r_in { (hw - radius) + (r_in * r_in - (dy - inner).powi(2)).sqrt() } else { -1.0 };
            let (solid_a, solid_b) = ((cx - half).ceil() as i32, (cx + half).floor() as i32);
            let line = &mut back[(y - strip_y) as usize * ww..][..ww];
            for x in xa..xb {
                let c = cols[(x - xa) as usize];
                let average = || {
                    let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                    for p in [orig[rows[0] + c[0]], orig[rows[0] + c[1]], orig[rows[1] + c[0]], orig[rows[1] + c[1]]] {
                        r += (p >> 16) & 0xFF;
                        g += (p >> 8) & 0xFF;
                        b += p & 0xFF;
                    }
                    (r / 4, g / 4, b / 4)
                };
                let target = &mut line[x as usize];
                if half > 0.0 && x >= solid_a && x < solid_b {
                    let (r, g, b) = average(); // inside: no shadow, no edge, no hairline
                    *target = r << 16 | g << 8 | b;
                    continue;
                }
                let px = x as f32 + 0.5;
                let sdf = rrect(px - cx, py - cy, hw, hh, radius);
                mix(target, BLACK, (1.0 - sstep(-2.0, reach as f32, rrect(px - cx, py - cy - 3.0 * self.scale, hw, hh, radius))) * 0.34);
                let a = cov(sdf, 1.0);
                if a > 0.0 {
                    let (r, g, b) = average();
                    mix(target, [r as f32, g as f32, b as f32], a);
                }
                mix(target, WHITE, cov(sdf.abs() - 0.75, 1.0) * 0.55);
            }
        }
    }

    /// The snapped window's blue line, drawn as far as the scan has come.
    fn border_lit(&self, scan: &Scan, d: Rect) {
        let r = scan.radius();
        let s = scan.win;
        let (cx, cy) = ((s.0 + s.2) as f32 / 2.0, (s.1 + s.3) as f32 / 2.0);
        let (hw, hh) = ((s.2 - s.0) as f32 / 2.0, (s.3 - s.1) as f32 / 2.0);
        self.each_px((s.0 - 3, s.1 - 3, s.2 + 3, s.3 + 3), d, |px, x, y| {
            if y >= s.1 + 2 && y < s.3 - 2 && x >= s.0 + 2 && x < s.2 - 2 {
                return;
            }
            let reached = ((r - (x as f32 + 0.5 - scan.origin.0).hypot(y as f32 + 0.5 - scan.origin.1)) + 1.0).fclamp(0.0, 1.0);
            let dist = rrect(x as f32 + 0.5 - cx, y as f32 + 0.5 - cy, hw, hh, 0.0);
            let (color, a) = if scan.soft { (WHITE, SOFT_LINE) } else { (BLUE, 0.55) };
            mix(px, color, cov((dist - 1.0).abs() - 1.0, 1.0) * a * reached);
        });
    }

    /// A 2 px line just outside the selection.
    fn border(&self, s: Rect, d: Rect, color: [f32; 3]) {
        let (cx, cy) = ((s.0 + s.2) as f32 / 2.0, (s.1 + s.3) as f32 / 2.0);
        let (hw, hh) = ((s.2 - s.0) as f32 / 2.0, (s.3 - s.1) as f32 / 2.0);
        self.each_px((s.0 - 3, s.1 - 3, s.2 + 3, s.3 + 3), d, |px, x, y| {
            if y >= s.1 + 2 && y < s.3 - 2 && x >= s.0 + 2 && x < s.2 - 2 {
                return; // the inside of the rectangle is left alone
            }
            let dist = rrect(x as f32 + 0.5 - cx, y as f32 + 0.5 - cy, hw, hh, 0.0);
            mix(px, color, cov((dist - 1.0).abs() - 1.0, 1.0) * 0.95);
        });
    }

    /// Round handles on the four corners; they pop in with the label.
    fn handles(&self, s: Rect, d: Rect) {
        let r = 5.0 * self.scale * ease_out_back(self.label_p).max(0.0);
        if r < 0.5 {
            return;
        }
        let m = r as i32 + 3;
        for (cx, cy) in [(s.0 as f32, s.1 as f32), (s.2 as f32, s.1 as f32), (s.0 as f32, s.3 as f32), (s.2 as f32, s.3 as f32)] {
            let (x, y) = (cx as i32, cy as i32);
            self.each_px((x - m, y - m, x + m, y + m), d, |px, x, y| {
                let dist = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
                mix(px, BLACK, cov(dist - (r + 1.2), 1.0) * 0.38);
                mix(px, WHITE, cov(dist - r, 1.0));
            });
        }
    }

    fn glyph(&self, c: char) -> Option<&TextBmp> {
        self.glyphs.get(GLYPHS.chars().position(|g| g == c)?)
    }

    fn glyph_width(&self, text: &str) -> f32 {
        text.chars().filter_map(|c| self.glyph(c)).map(|g| g.size().0).sum::<f32>() * self.scale
    }

    /// The size label: above the selection's top left corner, or inside it when there is no room.
    fn label_rect(&self, s: Rect) -> Rect {
        let (pw, ph) = ((self.glyph_width(&label_text(s)) + 28.0 * self.scale) as i32, (34.0 * self.scale) as i32);
        let gap = (12.0 * self.scale) as i32;
        let x = s.0.min(self.w - pw).max(0);
        let y = if s.1 - gap - ph >= 0 { s.1 - gap - ph } else { (s.1 + gap).min(self.h - ph) };
        (x, y, x + pw, y + ph)
    }

    /// The hint pill at rest: top center, where the capsule drops from.
    fn hint_rect(&self) -> Rect {
        let tw = self.hint.as_ref().map_or(0.0, |t| t.size().0) * self.scale;
        let (pw, ph) = ((tw + 44.0 * self.scale) as i32, (44.0 * self.scale) as i32);
        let x = (self.w - pw) / 2;
        let y = (12.0 * self.scale) as i32;
        (x, y, x + pw, y + ph)
    }

    /// Where the hint pill may be while it moves, shadow included.
    fn hint_dirty(&self) -> Rect {
        let r = self.hint_rect();
        let m = (16.0 * self.scale) as i32;
        (r.0 - m, 0, r.2 + m, r.3 + (m * 2))
    }

    /// The pill at `r` springing in with `p` (0..1): it comes from `off` logical px away and fades in.
    /// Returns where it is drawn and its opacity.
    fn springy_pill(&self, r: Rect, p: f32, off: f32, d: Rect) -> (Rect, f32) {
        let shift = ((1.0 - ease_out_back(p)) * off * self.scale) as i32;
        let (r, alpha) = ((r.0, r.1 + shift, r.2, r.3 + shift), ease_out(p));
        self.pill(r, d, alpha);
        (r, alpha)
    }

    /// A black capsule like the island's, with a faint shadow and hairline.
    fn pill(&self, r: Rect, d: Rect, alpha: f32) {
        let (cx, cy) = ((r.0 + r.2) as f32 / 2.0, (r.1 + r.3) as f32 / 2.0);
        let (hw, hh) = ((r.2 - r.0) as f32 / 2.0, (r.3 - r.1) as f32 / 2.0);
        let reach = (16.0 * self.scale) as i32;
        let drop = 3.0 * self.scale;
        self.each_px((r.0 - reach, r.1 - reach, r.2 + reach, r.3 + reach), d, |target, x, y| {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let outside = rrect(px - cx, py - cy - drop, hw, hh, hh);
            mix(target, BLACK, (1.0 - sstep(-2.0, reach as f32, outside)) * 0.30 * alpha);
            let sdf = rrect(px - cx, py - cy, hw, hh, hh);
            mix(target, BLACK, cov(sdf, 1.0) * 0.94 * alpha);
            mix(target, WHITE, cov(sdf.abs() - 0.5, 1.0) * 0.10 * alpha);
        });
    }

    fn glyph_text(&self, text: &str, mut x: f32, cy: f32, d: Rect, alpha: f32) {
        for g in text.chars().filter_map(|c| self.glyph(c)) {
            self.blit_text(g, x, cy, d, alpha);
            x += g.size().0 * self.scale;
        }
    }

    /// White text from an alpha bitmap, vertically centered on `cy`.
    fn blit_text(&self, t: &TextBmp, x: f32, cy: f32, d: Rect, alpha: f32) {
        let (lw, lh) = t.size();
        let (dw, dh) = (lw * self.scale, lh * self.scale);
        let (top, k) = (cy - dh / 2.0, TEXT_R / self.scale);
        let area = (x.floor() as i32, top.floor() as i32, (x + dw).ceil() as i32, (top + dh).ceil() as i32);
        // the raster is TEXT_R times finer than the screen: each pixel averages four bilinear taps (a box over
        // its whole footprint), not one point of it, or the edges go jagged
        let q = k * 0.25;
        self.each_px(area, d, |target, px, y| {
            let (u, v) = ((px as f32 + 0.5 - x) * k, (y as f32 + 0.5 - top) * k);
            let c = (t.sample(u - q, v - q) + t.sample(u + q, v - q) + t.sample(u - q, v + q) + t.sample(u + q, v + q)) * 0.25;
            mix(target, WHITE, c.powf(0.85) * alpha);
        });
    }

    // ---- result ---------------------------------------------------------------

    /// Takes the window at `win` alone: what lies over it (another window, a popup) stays out of the picture.
    fn take_window(&mut self, win: Rect) {
        if let Some(i) = self.windows.iter().position(|w| w.rect == win) {
            unsafe { self.own_pixels(i) };
        }
        self.copy(win);
    }

    /// Draws window `i` itself into the screen grab where it sits (PrintWindow with its full content, as the
    /// compositor has it: browsers and other GPU-drawn windows too), covering whatever was in front of it.
    /// False, and the grab left as it was, when the window cannot draw itself so (hung, or all black:
    /// protected content, some games).
    unsafe fn own_pixels(&mut self, i: usize) -> bool {
        use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
        let (hwnd, at) = (HWND(self.windows[i].hwnd as _), self.windows[i].rect);
        if IsHungAppWindow(hwnd).as_bool() {
            return false; // it would never answer
        }
        let mut full = RECT::default();
        if GetWindowRect(hwnd, &mut full).is_err() || full.right <= full.left || full.bottom <= full.top {
            return false;
        }
        let (fw, fh) = (full.right - full.left, full.bottom - full.top);
        let Some(own) = Surface::new(fw, fh) else { return false };
        const PW_RENDERFULLCONTENT: u32 = 2;
        if !PrintWindow(hwnd, own.dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool() {
            return false;
        }
        let src = own.pixels();
        if src.iter().step_by(61).all(|&p| p & 0x00FF_FFFF == 0) {
            return false; // nothing came: keep what the screen showed
        }
        // its visible frame (`at`, overlay coordinates) inside the picture of the whole window
        let (dx, dy) = (self.origin.0 - full.left, self.origin.1 - full.top);
        let (w, dst) = (self.w as usize, self.orig.pixels());
        for y in at.1..at.3 {
            let (sy, sx0, sx1) = (y + dy, at.0 + dx, at.2 + dx);
            if sy < 0 || sy >= fh || sx0 < 0 || sx1 > fw {
                continue;
            }
            let from = &src[(sy * fw + sx0) as usize..(sy * fw + sx1) as usize];
            dst[y as usize * w + at.0 as usize..y as usize * w + at.2 as usize].copy_from_slice(from);
        }
        true
    }

    /// Puts the selected part on the clipboard (as a bottom-up 24-bit bitmap) and fades out.
    fn copy(&mut self, r: Rect) {
        let (sw, sh) = ((r.2 - r.0) as usize, (r.3 - r.1) as usize);
        let stride = (sw * 3 + 3) & !3;
        let header = std::mem::size_of::<BITMAPINFOHEADER>();
        let copied = unsafe {
            OpenClipboard(self.hwnd).is_ok() && {
                let ok = crate::clipboard::write(CF_DIB.0 as u32, header + stride * sh, |ptr| {
                    let info = BITMAPINFOHEADER {
                        biSize: header as u32,
                        biWidth: sw as i32,
                        biHeight: sh as i32,
                        biPlanes: 1,
                        biBitCount: 24,
                        biCompression: BI_RGB.0,
                        biSizeImage: (stride * sh) as u32,
                        ..Default::default()
                    };
                    std::ptr::copy_nonoverlapping(&info as *const _ as *const u8, ptr, header);
                    let (src, out) = (self.orig.pixels(), std::slice::from_raw_parts_mut(ptr.add(header), stride * sh));
                    for row in 0..sh {
                        let line = &src[(r.1 as usize + row) * self.w as usize + r.0 as usize..][..sw];
                        let dst = &mut out[(sh - 1 - row) * stride..][..sw * 3];
                        for (px, d3) in line.iter().zip(dst.as_chunks_mut::<3>().0) {
                            d3.copy_from_slice(&px.to_le_bytes()[..3]); // B, G, R
                        }
                    }
                });
                let _ = CloseClipboard();
                ok
            }
        };
        // another app holding the clipboard: no "copied" card, nor a paste of the old content taken for this one
        if copied {
            self.taken = (sw as i32, sh as i32);
            crate::hook::SNIP_SEQ.store(unsafe { GetClipboardSequenceNumber() }, SeqCst);
        }
        // the selection lets go of the screen and flies to the capsule
        self.pending.push(self.drawn.unwrap_or(r));
        self.drawn = None;
        self.parts_dirty();
        self.set_part(None);
        (self.sel, self.snap, self.scan, self.scan_out) = (None, None, None, None);
        self.parts.clear();
        self.badges_dirty();
        self.fly = Some(Fly { from: r, t: 0.0, shown: None, told: false });
        self.last = Instant::now();
        self.kick();
    }

    // ---- the windows' parts -----------------------------------------------------

    /// The search's result: the parts get their glow, a wave bringing it from the pointer.
    fn parts_came(&mut self, generation: u32) {
        let Some((g, found)) = PARTS.lock().ok().and_then(|mut p| p.take()) else { return };
        // a window at a time, the front one first: each result holds all found so far
        if g != generation || g != self.parts_gen || self.leaving || self.fly.is_some() || found.len() <= self.parts.len() {
            return;
        }
        let first = self.parts.is_empty();
        let from = self.parts.len();
        self.parts = found.into_iter().map(|(win, rect)| Part { win, rect }).collect();
        if !self.parts_on {
            return; // kept for when Ctrl goes down
        }
        if first {
            self.glow_from_pointer();
        } else {
            for i in from..self.parts.len() {
                self.part_edges(i);
            }
            self.flush();
        }
        self.hover_pointer();
    }

    /// Ctrl down: the parts glow (a wave from the pointer) and the one under the pointer is offered. Ctrl up:
    /// they go, and so does a part's offer.
    fn set_parts_on(&mut self, on: bool) {
        if on == self.parts_on || self.leaving || self.fly.is_some() {
            return;
        }
        self.parts_on = on;
        if on {
            if !self.parts.is_empty() {
                self.glow_from_pointer();
            }
            self.hover_pointer();
        } else {
            self.parts_dirty();
            if self.part.is_some() {
                let old = self.drawn;
                self.set_part(None);
                self.set_snap(None);
                let now = self.deco_rect();
                self.drawn = None;
                self.pending.push(old.map_or(now, |o| union(o, now)));
                self.pending.push(self.hint_dirty());
            }
            self.glow_t = GLOW_S + 1.0;
            self.flush();
            self.kick();
        }
    }

    fn pointer(&self) -> (i32, i32) {
        let mut cur = POINT::default();
        let _ = unsafe { GetCursorPos(&mut cur) };
        (cur.x - self.origin.0, cur.y - self.origin.1)
    }

    fn glow_from_pointer(&mut self) {
        let (x, y) = self.pointer();
        self.glow_origin = (x as f32, y as f32);
        self.glow_t = 0.0;
        self.parts_dirty();
        self.kick();
    }

    /// The pointer may rest on a part already.
    fn hover_pointer(&mut self) {
        if self.sel.is_none() && !self.dragging {
            let (x, y) = self.pointer();
            self.hover_at(x, y);
        }
    }

    /// The smallest part of the front window under (x, y).
    fn part_at(&self, x: i32, y: i32) -> Option<usize> {
        if !self.parts_on {
            return None;
        }
        let inside = |r: Rect| x >= r.0 && x < r.2 && y >= r.1 && y < r.3;
        let win = self.windows.iter().position(|w| inside(w.rect))?;
        (0..self.parts.len())
            .filter(|&i| self.parts[i].win == win && inside(self.parts[i].rect))
            .min_by_key(|&i| { let r = self.parts[i].rect; (r.2 - r.0) as i64 * (r.3 - r.1) as i64 })
    }

    /// Hovers part `part` (or none): its pill pops in, its glow gives way to the scan's line.
    fn set_part(&mut self, part: Option<usize>) {
        if part == self.part {
            return;
        }
        if let Some(r) = self.part_pill_dirty() {
            self.pending.push(r);
        }
        for i in [self.part, part].into_iter().flatten() {
            self.part_edges(i);
        }
        self.part = part;
        self.part_p = 0.0;
        self.kick();
    }

    /// The hovered part's pill: at the bottom middle inside it, or below it when it does not fit.
    fn part_pill(&self) -> Option<Rect> {
        let p = self.parts.get(self.part?)?.rect;
        let (t, s) = (self.part_text.as_ref()?, self.scale);
        let (pw, ph, gap) = ((t.size().0 * s + 36.0 * s) as i32, (34.0 * s) as i32, (12.0 * s) as i32);
        let x = ((p.0 + p.2 - pw) / 2).clamp(0, (self.w - pw).max(0));
        let y = if p.3 - p.1 >= ph + 2 * gap && p.2 - p.0 >= pw + 2 * gap {
            p.3 - gap - ph
        } else if p.3 + gap + ph <= self.h {
            p.3 + gap
        } else {
            (p.1 - gap - ph).max(0)
        };
        Some((x, y, x + pw, y + ph))
    }

    /// Where the pill may be drawn on its way in, shadow included.
    fn part_pill_dirty(&self) -> Option<Rect> {
        let r = self.part_pill()?;
        let (m, v) = ((16.0 * self.scale) as i32, (30.0 * self.scale) as i32);
        Some((r.0 - m, r.1 - v, r.2 + m, r.3 + v))
    }

    /// The bands along part `i`'s edges: all its glow touches.
    fn part_edges(&mut self, i: usize) {
        let Some(r) = self.parts.get(i).map(|p| p.rect) else { return };
        let k = (4.0 * self.scale) as i32 + 4;
        let o = 3;
        self.pending.extend([
            (r.0 - o, r.1 - o, r.2 + o, r.1 + k),
            (r.0 - o, r.3 - k, r.2 + o, r.3 + o),
            (r.0 - o, r.1 + k, r.0 + k, r.3 - k),
            (r.2 - k, r.1 + k, r.2 + o, r.3 - k),
        ]);
    }

    fn parts_dirty(&mut self) {
        for i in 0..self.parts.len() {
            self.part_edges(i);
        }
    }

    /// The parts' faint glow (a line on the edge, a haze just inside it), brought by a wave from the pointer.
    fn parts_glow(&self, d: Rect) {
        if self.parts.is_empty() || self.leaving || !self.parts_on {
            return;
        }
        let k = self.scale;
        let running = self.glow_t < GLOW_S;
        let (ox, oy) = self.glow_origin;
        let far = [(0, 0), (self.w, 0), (0, self.h), (self.w, self.h)].iter().map(|&(x, y)| (x as f32 - ox).hypot(y as f32 - oy)).fold(0.0f32, f32::max);
        let band = 80.0 * k;
        let wave = (far + band) * ease_out(self.glow_t / GLOW_S);
        let haze = 4.0 * k;
        let inner = haze as i32 + 2;
        for (i, p) in self.parts.iter().enumerate() {
            let r = p.rect;
            if self.part == Some(i) || r.0 - 3 >= d.2 || r.2 + 3 <= d.0 || r.1 - 3 >= d.3 || r.3 + 3 <= d.1 {
                continue;
            }
            let (cx, cy) = ((r.0 + r.2) as f32 / 2.0, (r.1 + r.3) as f32 / 2.0);
            let (hw, hh) = ((r.2 - r.0) as f32 / 2.0 - 1.0, (r.3 - r.1) as f32 / 2.0 - 1.0);
            let rad = (6.0 * k).min(hw).min(hh);
            let glow = |px: &mut u32, x: i32, y: i32| {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let sdf = rrect(fx - cx, fy - cy, hw, hh, rad);
                let line = cov(sdf.abs() - 0.5, 1.0);
                let mist = if sdf < 0.0 { (1.0 + sdf / haze).max(0.0).powi(2) } else { 0.0 };
                let mut a = line * GLOW_LINE + mist * GLOW_IN;
                if running {
                    let behind = wave - (fx - ox).hypot(fy - oy);
                    let front = (1.0 - behind.abs() / (26.0 * k)).max(0.0);
                    a = a * (behind / band).fclamp(0.0, 1.0) + (line + mist * 0.5) * front * GLOW_FRONT;
                }
                mix(px, WHITE, a);
            };
            // the four edge bands only: the inside of a big part is not walked
            self.each_px((r.0 - 2, r.1 - 2, r.2 + 2, r.1 + inner), d, glow);
            self.each_px((r.0 - 2, r.3 - inner, r.2 + 2, r.3 + 2), d, glow);
            self.each_px((r.0 - 2, r.1 + inner, r.0 + inner, r.3 - inner), d, glow);
            self.each_px((r.2 - inner, r.1 + inner, r.2 + 2, r.3 - inner), d, glow);
        }
    }
}

// ---- the windows' parts, through UI Automation ------------------------------------

type Found = Vec<(usize, Rect)>; // (window index, part)
static PARTS: Mutex<Option<(u32, Found)>> = Mutex::new(None);
static PARTS_GEN: AtomicU32 = AtomicU32::new(0); // the search that counts: an older one's result is dropped

/// Looks for the parts of `wins` (handle, frame; front first) on a thread of its own and posts WM_SNIP_PARTS to
/// `to` after each window. Returns the search's generation.
fn find_parts(to: HWND, wins: Vec<(isize, Rect)>, origin: (i32, i32), scale: f32) -> u32 {
    let generation = PARTS_GEN.fetch_add(1, AcqRel) + 1;
    let to = to.0 as isize;
    let _ = std::thread::Builder::new().name("snip parts".into()).spawn(move || unsafe {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL); // never in the overlay's way
        // after each window, all found so far: the front window's parts are there without waiting for the rest
        parts_of(&wins, origin, scale, |so_far| {
            if PARTS_GEN.load(Acquire) != generation || so_far.is_empty() {
                return PARTS_GEN.load(Acquire) == generation; // false: the overlay closed, stop
            }
            if let Ok(mut p) = PARTS.lock() {
                *p = Some((generation, so_far.to_vec()));
            }
            let _ = PostMessageW(HWND(to as _), WM_SNIP_PARTS, WPARAM(generation as usize), LPARAM(0));
            true
        });
    });
    generation
}

/// Each window's tree, a level at a time (`each` hears all found after each window; false stops), down to PART_DEPTH levels smaller than the window, within PART_NODES elements a window and PART_TIME
/// in all (the calls time out on an app that does not answer). Kept: panes, groups, documents, pictures, lists,
/// tables, trees, tabs, toolbars, edits that are big enough, not almost the whole window, not under a window in
/// front, and not the same as one already kept (nested panes often share a rectangle).
unsafe fn parts_of(wins: &[(isize, Rect)], origin: (i32, i32), scale: f32, mut each: impl FnMut(&[(usize, Rect)]) -> bool) -> usize {
    use windows::core::Interface;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Accessibility::*;
    if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
        return 0;
    }
    let found = (|| {
        let mut out: Vec<(usize, Rect)> = Vec::new();
        let Ok(auto) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) else { return 0 };
        if let Ok(a2) = auto.cast::<IUIAutomation2>() {
            let _ = a2.SetConnectionTimeout(300);
            let _ = a2.SetTransactionTimeout(400);
        }
        let (Ok(cache), Ok(cond)) = (auto.CreateCacheRequest(), auto.ControlViewCondition()) else { return 0 };
        for id in [UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId, UIA_IsOffscreenPropertyId] {
            let _ = cache.AddProperty(id);
        }
        let kinds = [
            UIA_PaneControlTypeId, UIA_GroupControlTypeId, UIA_DocumentControlTypeId, UIA_ImageControlTypeId, UIA_ListControlTypeId,
            UIA_DataGridControlTypeId, UIA_TableControlTypeId, UIA_TreeControlTypeId, UIA_TabControlTypeId, UIA_ToolBarControlTypeId,
            UIA_EditControlTypeId, UIA_CustomControlTypeId, UIA_WindowControlTypeId,
        ];
        let start = Instant::now();
        let min = (PART_MIN * scale) as i32;
        let area = |r: Rect| (r.2 - r.0) as i64 * (r.3 - r.1) as i64;
        let overlap = |a: Rect, b: Rect| area((a.0.max(b.0), a.1.max(b.1), a.2.min(b.2).max(a.0.max(b.0)), a.3.min(b.3).max(a.1.max(b.1))));
        for (wi, &(hwnd, win)) in wins.iter().enumerate() {
            if out.len() >= PART_MAX || start.elapsed() > PART_TIME {
                break;
            }
            let Ok(root) = auto.ElementFromHandleBuildCache(HWND(hwnd as _), &cache) else { continue };
            let (mut level, mut seen) = (vec![(root, 0)], 0);
            for _ in 0..PART_LEVELS {
                let mut next = Vec::new();
                for (e, depth) in &level {
                    if seen >= PART_NODES || out.len() >= PART_MAX || start.elapsed() > PART_TIME {
                        break;
                    }
                    let Ok(kids) = e.FindAllBuildCache(TreeScope_Children, &cond, &cache) else { continue };
                    for k in 0..kids.Length().unwrap_or(0) {
                        seen += 1;
                        let Ok(c) = kids.GetElement(k) else { continue };
                        if c.CachedIsOffscreen().is_ok_and(|b| b.as_bool()) {
                            continue;
                        }
                        let Ok(b) = c.CachedBoundingRectangle() else { continue };
                        let r = ((b.left - origin.0).max(win.0), (b.top - origin.1).max(win.1), (b.right - origin.0).min(win.2), (b.bottom - origin.1).min(win.3));
                        if r.2 - r.0 < min || r.3 - r.1 < min * 2 / 3 {
                            continue; // too small, and so is all inside it
                        }
                        let kind = c.CachedControlType().unwrap_or_default();
                        let whole = area(r) * 10 >= area(win) * 9;
                        let keep = kinds.contains(&kind)
                            && !whole
                            && !wins[..wi].iter().any(|&(_, f)| overlap(r, f) > 0)
                            && !out.iter().any(|&(_, o)| overlap(o, r) * 10 >= area(o).max(area(r)) * 9);
                        if keep && out.len() < PART_MAX {
                            out.push((wi, r));
                        }
                        let depth = depth + usize::from(!whole);
                        if depth < PART_DEPTH {
                            next.push((c, depth));
                        }
                    }
                }
                level = next;
                if level.is_empty() {
                    break;
                }
            }
            if !each(&out) {
                break;
            }
        }
        out.len()
    })();
    CoUninitialize();
    found
}

/// `a` moved toward `b` by `k`/256.
#[inline(always)]
fn blend(a: u32, b: u32, k: u32) -> u32 {
    let k = k.min(256);
    let c = |shift: u32| ((((a >> shift) & 0xFF) * (256 - k) + ((b >> shift) & 0xFF) * k) >> 8) << shift;
    c(16) | c(8) | c(0)
}

fn grow(r: Rect, by: i32) -> Rect {
    (r.0 - by, r.1 - by, r.2 + by, r.3 + by)
}

/// A spring settling on 1: a little past it, then back.
fn ease_out_spring(t: f32) -> f32 {
    let t = t.fclamp(0.0, 1.0);
    1.0 - (-6.0 * t).exp() * (1.0 - t) * (7.5 * t).cos()
}

/// The badge's loop at `clock` seconds: which drawing shows (0 = the window, 1 = the camera, between: the
/// change) and how bright the camera's flash is.
fn loop_at(clock: f32) -> (f32, f32) {
    let p = clock.rem_euclid(LOOP_S);
    let glyph = match p {
        p if p < 1.6 => 0.0,
        p if p < 2.05 => ease_in_out((p - 1.6) / 0.45),
        p if p < 3.15 => 1.0,
        p => 1.0 - ease_in_out((p - 3.15) / 0.45),
    };
    // the flash goes off once the camera is there: a quick rise, a slower fade
    let f = p - 2.15;
    let flash = if (0.0..0.55).contains(&f) { (f / 0.06).min(1.0) * (1.0 - ((f - 0.06).max(0.0) / 0.49)).powi(2) } else { 0.0 };
    (glyph, flash)
}

/// The badge's window (a frame with its title bar) and camera, from Windows' own icon font: Segoe Fluent Icons
/// on Windows 11, Segoe MDL2 Assets on 10 (the same two drawings, squarer). Nothing of them is in the exe.
fn badge_glyphs(icon_n: i32) -> [Option<TextBmp>; 2] {
    let fluent = std::env::var_os("WINDIR").is_some_and(|w| std::path::Path::new(&w).join("Fonts").join("SegoeIcons.ttf").exists());
    let face = if fluent { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" };
    ['\u{E737}', '\u{E722}'].map(|c| crate::text::raster_face(&c.to_string(), -(icon_n * TEXT_R as i32), 400, face))
}

/// `p` moved toward BLUE by `a`/256, in integers: the whole of a big window is tinted as the scan goes over it.
#[inline(always)]
fn tinted(p: u32, a: u32) -> u32 {
    let c = |shift: u32, to: u32| {
        let from = (p >> shift) & 0xFF;
        ((from * (256 - a) + to * a) >> 8) << shift
    };
    c(16, BLUE[0] as u32) | c(8, BLUE[1] as u32) | c(0, BLUE[2] as u32)
}

/// The windows a screenshot could take whole, in overlay coordinates and clipped to it, the front one first:
/// visible, not minimized, not hidden by the system (cloaked), not a tool window, not the desktop or the
/// taskbar, not this app's own. Those whose top right corner is not under another get a badge, with their icon.
unsafe fn windows_on_screen(screen: Rect, bscale: f32, icon_n: i32) -> Vec<Win> {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
    struct Found {
        list: Vec<(HWND, Rect)>,
        screen: Rect, // x, y, width, height of the virtual screen
        me: u32,
    }
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        let f = &mut *(lp.0 as *mut Found);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let tool = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || tool || pid == f.me {
            return TRUE;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4).is_ok() && cloaked != 0 {
            return TRUE;
        }
        let mut class = [0u16; 32];
        let n = GetClassNameW(hwnd, &mut class) as usize;
        if matches!(String::from_utf16_lossy(&class[..n]).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
            return TRUE;
        }
        // the frame without its invisible resize border and shadow
        let mut r = RECT::default();
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
            let _ = GetWindowRect(hwnd, &mut r);
        }
        let (sx, sy, sw, sh) = f.screen;
        let r = ((r.left - sx).max(0), (r.top - sy).max(0), (r.right - sx).min(sw), (r.bottom - sy).min(sh));
        if r.2 - r.0 >= SNAP_MIN && r.3 - r.1 >= SNAP_MIN {
            f.list.push((hwnd, r));
        }
        TRUE
    }
    let mut found = Found { list: Vec::new(), screen, me: windows::Win32::System::Threading::GetCurrentProcessId() };
    let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut Found as isize));
    let (radius, inset) = (BADGE_R * bscale, BADGE_IN * bscale);
    let mut out = Vec::with_capacity(found.list.len());
    for (i, &(hwnd, r)) in found.list.iter().enumerate() {
        let mut title = [0u16; 256];
        let n = GetWindowTextW(hwnd, &mut title).max(0) as usize;
        let title = String::from_utf16_lossy(&title[..n]).trim().to_string();
        let (cx, cy) = (r.2 as f32 - inset - radius, r.1 as f32 + inset + radius);
        let wide = (r.2 - r.0) as f32 > 8.0 * radius && (r.3 - r.1) as f32 > 4.0 * radius;
        // a window in front over any of the badge's corners hides it
        let corners = [(cx - radius, cy - radius), (cx + radius, cy - radius), (cx - radius, cy + radius), (cx + radius, cy + radius)];
        let hidden = found.list[..i].iter().any(|&(_, f)| corners.iter().any(|&(x, y)| x >= f.0 as f32 && x < f.2 as f32 && y >= f.1 as f32 && y < f.3 as f32));
        let badge = (wide && !hidden && !title.is_empty()).then_some((cx, cy));
        let icon = if badge.is_some() { window_icon(hwnd, icon_n) } else { Vec::new() };
        out.push(Win { hwnd: hwnd.0 as isize, rect: r, title, icon, badge, label: None, open: 0.0 });
    }
    out
}

/// The window's icon drawn at `n` px, premultiplied ARGB; empty when it has none. Drawn once on black and once
/// on white: the difference gives the alpha of any icon, old ones with only a mask included.
unsafe fn window_icon(hwnd: HWND, n: i32) -> Vec<u32> {
    let ask = |kind: u32| {
        let mut got = 0usize;
        let _ = SendMessageTimeoutW(hwnd, WM_GETICON, WPARAM(kind as usize), LPARAM(0), SMTO_ABORTIFHUNG, 60, Some(&mut got));
        got
    };
    let icon = [ask(ICON_SMALL2), ask(ICON_BIG), ask(ICON_SMALL), GetClassLongPtrW(hwnd, GCLP_HICONSM), GetClassLongPtrW(hwnd, GCLP_HICON)]
        .into_iter()
        .find(|&h| h != 0);
    let (Some(icon), Some(dark), Some(light)) = (icon, Surface::new(n, n), Surface::new(n, n)) else { return Vec::new() };
    light.pixels().fill(0x00FF_FFFF);
    for s in [&dark, &light] {
        let _ = DrawIconEx(s.dc, 0, 0, HICON(icon as _), n, n, 0, None, DI_NORMAL);
    }
    dark.pixels()
        .iter()
        .zip(light.pixels().iter())
        .map(|(&k, &w)| {
            let a = 255 - (((w >> 8) & 0xFF).saturating_sub((k >> 8) & 0xFF)).min(255);
            a << 24 | (k & 0x00FF_FFFF)
        })
        .collect()
}

/// 5/8 of the brightness: x/2 + x/8 on all three channels at once.
#[inline(always)]
fn dimmed(p: u32) -> u32 {
    ((p >> 1) & 0x007F_7F7F) + ((p >> 3) & 0x001F_1F1F)
}

/// `px` moved toward `color` by `a` (left alone when `a` is not above 0).
#[inline]
fn mix(px: &mut u32, color: [f32; 3], a: f32) {
    if a > 0.0 {
        let c = |shift: u32, to: f32| {
            let from = ((*px >> shift) & 0xFF) as f32;
            (from + (to - from) * a) as u32
        };
        *px = (c(16, color[0]) << 16) | (c(8, color[1]) << 8) | c(0, color[2]);
    }
}

/// The smallest rectangle around both.
fn union(a: Rect, b: Rect) -> Rect {
    (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
}

/// What the size label says.
fn label_text(s: Rect) -> String {
    format!("{} × {}", s.2 - s.0, s.3 - s.1)
}

// ---- frames on the display's beat ----------------------------------------------

static BEAT_ON: AtomicBool = AtomicBool::new(false);
static BEAT_PENDING: AtomicBool = AtomicBool::new(false); // a frame message is on its way
static BEAT_TARGET: AtomicIsize = AtomicIsize::new(0);
static BEAT_GEN: AtomicU32 = AtomicU32::new(0); // which thread is the current one: an old one ends

/// While something moves, a small thread waits for each vertical blank (DwmFlush) and posts one frame to the
/// overlay: the flight to the capsule moves in step with the display, whatever else (a video) is playing.
///
/// A thread left over from an overlay that closed (it may be inside DwmFlush when that happens) must not post
/// to it: the frame would be lost with the window and BEAT_PENDING stay set, and the next overlay would get no
/// frames at all (no hover, no drag, a copy that never flies off and never closes). So each thread has its
/// generation and ends when it is not the current one, and a post that fails clears the flag.
fn beat_start(hwnd: HWND) {
    BEAT_TARGET.store(hwnd.0 as isize, Relaxed);
    if BEAT_ON.swap(true, AcqRel) {
        return;
    }
    let generation = BEAT_GEN.fetch_add(1, AcqRel) + 1;
    BEAT_PENDING.store(false, Release);
    let _ = std::thread::Builder::new().name("snip frames".into()).spawn(move || {
        let current = || BEAT_ON.load(Acquire) && BEAT_GEN.load(Acquire) == generation;
        while current() {
            let before = Instant::now();
            if unsafe { windows::Win32::Graphics::Dwm::DwmFlush() }.is_err() || before.elapsed() < std::time::Duration::from_micros(500) {
                std::thread::sleep(std::time::Duration::from_millis(8)); // no compositor: a steady beat
            }
            if current() && !BEAT_PENDING.swap(true, AcqRel) {
                let posted = unsafe { PostMessageW(HWND(BEAT_TARGET.load(Relaxed) as _), WM_SNIP_FRAME, WPARAM(0), LPARAM(0)) };
                if posted.is_err() {
                    BEAT_PENDING.store(false, Release); // the window is gone: nothing will clear it
                }
            }
        }
    });
}

fn beat_stop() {
    BEAT_ON.store(false, Release);
    BEAT_GEN.fetch_add(1, AcqRel);
    BEAT_PENDING.store(false, Release);
}
