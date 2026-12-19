// What the pinned capsule's visualizer listens to: the sound that goes to the speakers, split into five bands
// (bass up to treble). A WASAPI loopback capture feeds a short window of samples to a few Goertzel filters per
// band (a handful of multiplications per sample: no FFT, no allocation). The thread exists only while the
// pinned capsule needs it: it sleeps on a condition variable otherwise and the capture is closed.
//
// A Windows audio call can hang and never return (a session list or a device opened while the media's app
// changes, the audio service at startup). So the capture stamps a heartbeat on every read, and `watch` (from
// the pinned capsule's poll) leaves a thread that has gone quiet behind and starts a new one: whichever call
// hung, the bars come back within seconds. A thread left behind ends as soon as its call returns.

use std::f32::consts::TAU;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::Result;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use crate::gfx::FClamp;

pub const BANDS: usize = 5;
const WINDOW: usize = 2048; // samples looked at: about 43 ms
const POLL_MS: u64 = 24;
/// The capture's buffer (100 ns units): half a second, so a late wake-up loses nothing.
const BUFFER_100NS: i64 = 5_000_000;
/// Frequencies (Hz) checked inside each band.
const BINS: [[f32; 2]; BANDS] = [[55.0, 95.0], [180.0, 320.0], [650.0, 1100.0], [2000.0, 3600.0], [6000.0, 10500.0]];
/// Higher bands carry less energy in music: lift them a little so all five bars move.
const TILT_DB: [f32; BANDS] = [0.0, 3.0, 7.0, 11.0, 15.0];

static LEVELS: [AtomicU32; BANDS] = [const { AtomicU32::new(0) }; BANDS]; // f32 bits, 0..1
static GATE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
static GENERATION: AtomicU32 = AtomicU32::new(0); // the capture thread that counts; 0: none yet
static ALIVE_MS: AtomicU64 = AtomicU64::new(0); // the capture's last sign of life (ms, see `now_ms`)
const STUCK_MS: u64 = 5000; // this long without one while the visualizer is wanted: it hung

thread_local! {
    static MINE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; // this thread's generation
}

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

fn spawn() {
    let generation = GENERATION.fetch_add(1, Relaxed) + 1;
    ALIVE_MS.store(now_ms(), Relaxed);
    std::thread::Builder::new().name("spectrum".into()).spawn(move || run(generation)).ok();
}

/// Is this thread still the capture (not one left behind)?
fn current() -> bool {
    MINE.with(|m| m.get()) == GENERATION.load(Relaxed)
}

/// Band levels 0..1 as of the last look at the sound.
pub fn levels() -> [f32; BANDS] {
    std::array::from_fn(|i| f32::from_bits(LEVELS[i].load(Relaxed)))
}

/// Starts listening (idempotent).
pub fn start() {
    if GENERATION.load(Relaxed) == 0 {
        spawn();
    }
    if let Ok(mut on) = GATE.0.lock() {
        if !*on {
            *on = true;
            ALIVE_MS.store(now_ms(), Relaxed); // the capture gets its time to open
            GATE.1.notify_all();
        }
    }
}

/// Called every few seconds while the pinned capsule shows playing music: a capture that has given no sign of
/// life for STUCK_MS is stuck in a call; a new thread takes over.
pub fn watch() {
    if !wanted() || GENERATION.load(Relaxed) == 0 || now_ms().saturating_sub(ALIVE_MS.load(Relaxed)) < STUCK_MS {
        return;
    }
    crate::log_start("visualizer: the capture hung, a new one took over");
    spawn();
}

/// Stops listening and lets go of the audio device.
pub fn stop() {
    if let Ok(mut on) = GATE.0.lock() {
        *on = false;
    }
}

fn wanted() -> bool {
    GATE.0.lock().map(|g| *g).unwrap_or(false)
}

/// Wanted, and this thread is still the capture.
fn go_on() -> bool {
    current() && wanted()
}

fn publish(values: [f32; BANDS]) {
    for (slot, v) in LEVELS.iter().zip(values) {
        slot.store(v.to_bits(), Relaxed);
    }
}

fn run(generation: u32) {
    MINE.with(|m| m.set(generation));
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        // while only the pinned capsule shows, the process runs at idle priority with EcoQoS (main.rs): a game
        // that fills every core would starve this thread, the capture's buffer would run over and the bars
        // would freeze. It wakes every 24 ms for about a tenth of a millisecond: at the top, and at full speed.
        use windows::Win32::System::Threading::*;
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        let full_speed = THREAD_POWER_THROTTLING_STATE { Version: THREAD_POWER_THROTTLING_CURRENT_VERSION, ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED, StateMask: 0 };
        let _ = SetThreadInformation(GetCurrentThread(), ThreadPowerThrottling, &full_speed as *const _ as *const _, std::mem::size_of::<THREAD_POWER_THROTTLING_STATE>() as u32);
    }
    loop {
        if !current() {
            return; // left behind: a newer thread captures
        }
        {
            let Ok(on) = GATE.0.lock() else { return };
            if !*on {
                publish([0.0; BANDS]);
                if GATE.1.wait_while(on, |on| !*on && current()).is_err() {
                    return;
                }
                continue;
            }
        }
        if unsafe { capture() }.is_err() && current() {
            ALIVE_MS.store(now_ms(), Relaxed); // failing is not hanging: it tries again
            std::thread::sleep(Duration::from_millis(600)); // no device right now (or it changed): try again
        }
    }
}

/// How to read the samples the device hands over.
struct Format {
    channels: usize,
    float: bool,
    bytes: usize, // per sample: 2, 3 or 4 (float is always 4)
    rate: f32,
}

impl Format {
    /// Sample `i` of a buffer, -1..1.
    unsafe fn sample(&self, data: *const u8, i: usize) -> f32 {
        let p = data.add(i * self.bytes);
        match (self.float, self.bytes) {
            (true, _) => (p as *const f32).read_unaligned(),
            (false, 2) => f32::from((p as *const i16).read_unaligned()) / 32768.0,
            (false, 3) => (i32::from_le_bytes([0, *p, *p.add(1), *p.add(2)]) >> 8) as f32 / 8_388_608.0,
            _ => (p as *const i32).read_unaligned() as f32 / 2_147_483_648.0,
        }
    }
}

unsafe fn capture() -> Result<()> {
    let device_now = crate::device::RENDER_CHANGES.load(Relaxed); // a new default device ends this capture
    let app = crate::media::source_app(); // another app taking over the media ends it too
    // the app playing the media alone (and its child processes: a browser plays from one), else everything
    // the speakers get (Windows before 10 2004, or an app whose process cannot be told from its id)
    if let Some((client, format)) = app_pid(&app).and_then(|pid| app_client(pid).ok()) {
        let capture = client.GetService::<IAudioCaptureClient>()?;
        client.Start()?;
        let result = listen(&capture, &format, device_now, &app, true);
        let _ = client.Stop();
        return result;
    }
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
    let mix = client.GetMixFormat()?;
    let format = {
        let m = &*mix;
        let (tag, bits) = (m.wFormatTag, m.wBitsPerSample);
        let channels = usize::from(m.nChannels).max(1);
        // the container size: a 24-bit sample may sit in 4 bytes
        let bytes = (usize::from(m.nBlockAlign) / channels).max(usize::from(bits / 8));
        Format { channels, float: tag == 3 || (tag == 0xFFFE && bits == 32), bytes, rate: m.nSamplesPerSec as f32 }
    };
    if !format.float && !(2..=4).contains(&format.bytes) || format.float && format.bytes != 4 {
        CoTaskMemFree(Some(mix as *const _));
        return Err(windows::Win32::Foundation::E_FAIL.into()); // a format this cannot read
    }
    let started = client
        .Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, BUFFER_100NS, 0, mix, None)
        .and_then(|_| client.GetService::<IAudioCaptureClient>());
    CoTaskMemFree(Some(mix as *const _));
    let capture = started?;
    client.Start()?;
    let result = listen(&capture, &format, device_now, &app, false);
    let _ = client.Stop();
    result
}

/// The process that plays the sound of the app whose AppUserModelId is `app`: "Spotify.exe" (or "Chrome") names
/// its exe; a packaged app ("AppleInc.AppleMusicWin_...!App") counts every process of its package (Apple Music
/// plays from a helper of its own, not from its window's process). Of several, the one with sound going out
/// now, else the one the others descend from.
unsafe fn app_pid(app: &str) -> Option<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    if app.is_empty() {
        return None;
    }
    let family = app.split_once('!').map(|(f, _)| f);
    let exe = if app.to_ascii_lowercase().ends_with(".exe") { app.to_string() } else { format!("{app}.exe") };
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
    let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut found: Vec<(u32, u32)> = Vec::new(); // (pid, parent)
    let mut more = Process32FirstW(snap, &mut e).is_ok();
    while more {
        let matches = match family {
            Some(family) => OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, e.th32ProcessID).is_ok_and(|h| {
                let mut buf = [0u16; 128];
                let mut len = buf.len() as u32;
                let ok = windows::Win32::Storage::Packaging::Appx::GetPackageFamilyName(h, &mut len, windows::core::PWSTR(buf.as_mut_ptr())).is_ok();
                let _ = CloseHandle(h);
                ok && String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1)]).eq_ignore_ascii_case(family)
            }),
            None => {
                let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                String::from_utf16_lossy(&e.szExeFile[..n]).eq_ignore_ascii_case(&exe)
            }
        };
        if matches {
            found.push((e.th32ProcessID, e.th32ParentProcessID));
        }
        more = Process32NextW(snap, &mut e).is_ok();
    }
    let _ = CloseHandle(snap);
    let sessions = audio_sessions();
    let has = |pid: u32, active: bool| sessions.iter().any(|&(p, a)| p == pid && (a || !active));
    found
        .iter()
        .find(|f| has(f.0, true)) // sound going out now
        .or_else(|| found.iter().find(|f| has(f.0, false))) // between two songs: the process that plays at all
        .or_else(|| found.iter().find(|(_, parent)| !found.iter().any(|(p, _)| p == parent)))
        .map(|f| f.0)
}

/// The processes with an audio session on the default output, and whether it is playing now.
unsafe fn audio_sessions() -> Vec<(u32, bool)> {
    let mut out = Vec::new();
    let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
    let Ok(sessions) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia).and_then(|d| d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)).and_then(|m| m.GetSessionEnumerator()) else { return out };
    for i in 0..sessions.GetCount().unwrap_or(0) {
        if let Ok(control) = sessions.GetSession(i).and_then(|c| windows::core::Interface::cast::<IAudioSessionControl2>(&c)) {
            if let Ok(pid) = control.GetProcessId() {
                out.push((pid, control.GetState() == Ok(AudioSessionStateActive)));
            }
        }
    }
    out
}

/// Says the activation finished: ActivateAudioInterfaceAsync calls back on a thread of its own.
#[windows::core::implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct Activated(windows::Win32::Foundation::HANDLE);

impl IAgileObject_Impl for Activated_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(&self, _: Option<&IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        unsafe { windows::Win32::System::Threading::SetEvent(self.0) }
    }
}

/// A loopback capture of one process and its children (Windows 10 2004 and later), 16-bit stereo at 44.1 kHz.
unsafe fn app_client(pid: u32) -> Result<(IAudioClient, Format)> {
    use windows::core::{Interface, HRESULT, IUnknown};
    use windows::Win32::Foundation::{CloseHandle, E_FAIL, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    let params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 { ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: pid, ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE } },
    };
    // a PROPVARIANT holding the parameters as a blob (VT_BLOB), laid out by hand: nothing for it to free
    #[repr(C)]
    struct Blob {
        vt: u16,
        reserved: [u16; 3],
        size: u32,
        data: *const AUDIOCLIENT_ACTIVATION_PARAMS,
    }
    let blob = Blob { vt: 65, reserved: [0; 3], size: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32, data: &params };
    let event = CreateEventW(None, false, false, None)?;
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(event).into();
    let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&blob as *const Blob as *const windows::core::PROPVARIANT), &handler);
    let done = op.is_ok() && WaitForSingleObject(event, 3000) == WAIT_OBJECT_0;
    let _ = CloseHandle(event);
    if !done {
        return Err(E_FAIL.into());
    }
    let (mut hr, mut got): (HRESULT, Option<IUnknown>) = (HRESULT(0), None);
    op?.GetActivateResult(&mut hr, &mut got)?;
    hr.ok()?;
    let client: IAudioClient = got.ok_or(windows::core::Error::from(E_FAIL))?.cast()?;
    let wave = WAVEFORMATEX { wFormatTag: 1, nChannels: 2, nSamplesPerSec: 44100, nAvgBytesPerSec: 44100 * 4, nBlockAlign: 4, wBitsPerSample: 16, cbSize: 0 };
    client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, BUFFER_100NS, 0, &wave, None)?;
    Ok((client, Format { channels: 2, float: false, bytes: 2, rate: 44100.0 }))
}

/// Reads the capture until the visualizer is no longer wanted (or the default device, or the media's app,
/// changes). `one_app`: it hears one process; when that stays silent while the media plays, it was the wrong
/// one (a song changing as it was chosen), and it ends so the right one is chosen again.
unsafe fn listen(capture: &IAudioCaptureClient, format: &Format, device_now: u32, app: &str, one_app: bool) -> Result<()> {
    let mut heard_at = std::time::Instant::now();
    let window: Vec<f32> = (0..WINDOW).map(|i| 0.5 - 0.5 * (TAU * i as f32 / WINDOW as f32).cos()).collect(); // Hann
    let coefficients: [[f32; 2]; BANDS] = std::array::from_fn(|b| std::array::from_fn(|k| 2.0 * (TAU * BINS[b][k] / format.rate).cos()));
    let mut ring = vec![0.0f32; WINDOW];
    let mut frame = vec![0.0f32; WINDOW];
    let mut at = 0usize;
    let mut shown = [0.0f32; BANDS];
    loop {
        if !go_on() || crate::device::RENDER_CHANGES.load(Relaxed) != device_now || crate::media::source_app() != app {
            return Ok(());
        }
        ALIVE_MS.store(now_ms(), Relaxed);
        if one_app && heard_at.elapsed() > Duration::from_secs(3) {
            if crate::media::playing() {
                return Ok(());
            }
            heard_at = std::time::Instant::now(); // paused: silence is right
        }
        std::thread::sleep(Duration::from_millis(POLL_MS));
        let mut fresh = false;
        loop {
            let frames = capture.GetNextPacketSize()?;
            if frames == 0 {
                break;
            }
            let (mut data, mut got, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
            capture.GetBuffer(&mut data, &mut got, &mut flags, None, None)?;
            let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
            for f in 0..got as usize {
                let mut sum = 0.0;
                if !silent {
                    for c in 0..format.channels {
                        sum += format.sample(data, f * format.channels + c);
                    }
                }
                ring[at] = sum / format.channels as f32;
                if ring[at] != 0.0 {
                    heard_at = std::time::Instant::now();
                }
                at = (at + 1) % WINDOW;
            }
            fresh |= got > 0;
            capture.ReleaseBuffer(got)?;
        }

        let mut now = [0.0f32; BANDS];
        if fresh {
            // oldest sample first, with the window applied once for all ten filters
            for i in 0..WINDOW {
                frame[i] = ring[(at + i) % WINDOW] * window[i];
            }
            for b in 0..BANDS {
                let mut power = 0.0;
                for &coef in &coefficients[b] {
                    let (mut s1, mut s2) = (0.0f32, 0.0f32);
                    for &x in &frame {
                        let s0 = x + coef * s1 - s2;
                        s2 = s1;
                        s1 = s0;
                    }
                    power += s1 * s1 + s2 * s2 - coef * s1 * s2;
                }
                // amplitude of the tone (the Hann window halves it), in dB, then a fixed scale for a bar
                let amplitude = (power * 0.5).sqrt() * 4.0 / WINDOW as f32;
                let db = 20.0 * amplitude.max(1e-6).log10() + TILT_DB[b];
                now[b] = ((db + 62.0) / 44.0).fclamp(0.0, 1.0);
            }
        }
        // nothing arrives while nothing plays: let the bars fall
        for b in 0..BANDS {
            shown[b] = if now[b] > shown[b] { now[b] } else { (shown[b] - 0.07).max(now[b]) };
        }
        publish(shown);
    }
}

/// The visualizer's rhythm mode: the bars show what is new in the sound, not how loud it is. Each band is
/// measured against its own recent average (a steady loud note sits still, a hit jumps), and a bass hit
/// bounces every bar, the low ones most. Five subtractions a frame on the levels already there: nothing more
/// is listened to or computed.
#[derive(Default)]
pub struct Rhythm {
    avg: [f32; BANDS], // each band's level over the last moment (0..1 as `levels`)
    beat: f32,         // the bass hit's bounce, 1 at the hit, falling
    since: f32,        // seconds since the last hit
    started: bool,
}

/// How far over its average a band must rise for a full bar: 0.2 of the 44 dB scale, about 9 dB.
const RISE_FULL: f32 = 0.2;
/// A bass hit: this far over the bass average (about 4 dB), no sooner than 130 ms after the last one.
const HIT_RISE: f32 = 0.09;
const HIT_GAP: f32 = 0.13;
const WEIGHT: [f32; BANDS] = [1.0, 0.85, 0.7, 0.6, 0.5];

impl Rhythm {
    /// Bar heights 0..1 for `heard` (as `levels`), `dt` seconds after the last call.
    pub fn step(&mut self, heard: [f32; BANDS], dt: f32) -> [f32; BANDS] {
        if !self.started {
            (self.avg, self.started) = (heard, true);
        }
        self.since += dt;
        if heard[0] - self.avg[0] > HIT_RISE && self.since > HIT_GAP {
            (self.beat, self.since) = (1.0, 0.0);
        }
        self.beat *= (-dt / 0.15).exp();
        let follow = 1.0 - (-dt / 0.4).exp();
        std::array::from_fn(|i| {
            let rise = ((heard[i] - self.avg[i]) / RISE_FULL).fclamp(0.0, 1.0);
            self.avg[i] += (heard[i] - self.avg[i]) * follow;
            rise.max(self.beat * WEIGHT[i])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Rhythm, BANDS};

    /// A steady loud sound settles to still bars; a bass hit every half second bounces them each time.
    #[test]
    fn rhythm() {
        let mut r = Rhythm::default();
        let dt = 0.016;
        let mut last = [0.0; BANDS];
        for _ in 0..200 {
            last = r.step([0.9; BANDS], dt);
        }
        assert!(last.iter().all(|&b| b < 0.05), "steady sound: {last:?}");
        let mut hits = 0;
        for f in 0..300 {
            let t = f as f32 * dt;
            let kick = (t % 0.5) < 0.05;
            let bars = r.step([if kick { 1.0 } else { 0.8 }, 0.6, 0.5, 0.4, 0.3], dt);
            if kick && (t % 0.5) < dt {
                hits += usize::from(bars[0] > 0.9 && bars[4] > 0.4);
            }
        }
        assert!(hits >= 8, "{hits} bounces for 9 kicks");
    }
}

#[cfg(test)]
mod app_capture {
    /// Hears one process alone: `cargo test --release app_capture -- --ignored --nocapture` while
    /// `RK_PID` (playing) and `RK_QUIET_PID` (not playing) are set.
    #[test]
    #[ignore]
    fn one_process_only() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            for var in ["RK_PID", "RK_QUIET_PID"] {
                let pid: u32 = std::env::var(var).unwrap().parse().unwrap();
                let (client, format) = super::app_client(pid).expect("process loopback");
                let capture = client.GetService::<super::IAudioCaptureClient>().unwrap();
                client.Start().unwrap();
                let (mut loudest, mut frames) = (0f32, 0usize);
                for _ in 0..60 {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    while capture.GetNextPacketSize().unwrap() > 0 {
                        let (mut data, mut got, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                        capture.GetBuffer(&mut data, &mut got, &mut flags, None, None).unwrap();
                        for i in 0..got as usize * 2 {
                            loudest = loudest.max(format.sample(data, i).abs());
                        }
                        frames += got as usize;
                        capture.ReleaseBuffer(got).unwrap();
                    }
                }
                let _ = client.Stop();
                println!("{var} {pid}: {frames} frames, loudest {loudest:.4}");
            }
        }
    }
}

#[cfg(test)]
mod app_lookup {
    /// The process of `RK_APP` (an AppUserModelId) is found and heard: `cargo test --release app_lookup -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn find_and_hear() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            let app = std::env::var("RK_APP").unwrap();
            let pid = super::app_pid(&app).expect("process of the app");
            let (client, format) = super::app_client(pid).expect("capture");
            let capture = client.GetService::<super::IAudioCaptureClient>().unwrap();
            client.Start().unwrap();
            let mut loudest = 0f32;
            for _ in 0..40 {
                std::thread::sleep(std::time::Duration::from_millis(25));
                while capture.GetNextPacketSize().unwrap() > 0 {
                    let (mut data, mut got, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                    capture.GetBuffer(&mut data, &mut got, &mut flags, None, None).unwrap();
                    for i in 0..got as usize * 2 {
                        loudest = loudest.max(format.sample(data, i).abs());
                    }
                    capture.ReleaseBuffer(got).unwrap();
                }
            }
            println!("{app}: pid {pid}, loudest {loudest:.4}");
        }
    }
}

#[cfg(test)]
mod whole_path {
    /// The visualizer's own path with `RK_APP` as the media's app: `cargo test --release whole_path -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn levels_come() {
        crate::media::set_source(&std::env::var("RK_APP").unwrap());
        super::start();
        for _ in 0..12 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            println!("{:?}", super::levels());
        }
    }
}
