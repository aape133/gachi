//! The gachi DAW plugin (VST3, Windows): put it at the end of the track (or group, or
//! master) whose sound you want to play with others. Each block it
//!
//! 1. hands the block to the gachi app over the same-PC bridge (`gachi-bridge`): sent to
//!    the room as is (after the DAW's effects),
//! 2. waits a moment for the app's answer: the other players, mixed (usually back within
//!    microseconds: then played in this very block, no added delay),
//! 3. outputs your own sound (at the level gachi's "own sound" fader sets; the plugin's own
//!    "My sound" switch can turn it off) plus that mix.
//!
//! The order matters: the block is sent before the mix is added, so the others' sound never
//! goes back to them. Without the app (not running, or not in DAW mode) the plugin passes the
//! sound through unchanged and keeps looking for it in the background; no DAW thread ever
//! waits on that. Parameters: "Bypass" (the DAW's bypass button: plain pass-through, nothing
//! sent) and "My sound" (hear yourself through the plugin, or not: off when you listen to
//! the interface's direct monitoring instead). No editor: the DAW shows its generic one.

#![allow(non_snake_case)]
// Every VST3 method is `unsafe fn` (the host hands raw pointers). The rules here: a pointer
// from the host is checked for null before use; buffers are read only within the sizes the
// host states (and the bus layout we agreed to); nothing on the audio thread blocks.

use std::cell::Cell;
use std::ffi::{c_char, c_void, CString};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vst3::{uid, Class, ComRef, ComWrapper, Steinberg::Vst::*, Steinberg::*};

mod controller;
mod factory;
mod link;
mod processor;

use controller::*;
use factory::*;
use link::*;
use processor::*;

const NAME: &str = "gachi";

const VENDOR: &str = "gachi";

/// Parameter ids.
const P_BYPASS: u32 = 0;

const P_OWN: u32 = 1;

/// VST3's "never ends": the DAW keeps calling us during silence (else it may stop processing
/// a silent track, and the others' sound would stop with it).
const INFINITE_TAIL: u32 = u32::MAX;

/// Longest the plugin waits for the app's mix: a quarter of the block, at most this much
/// (measured: the answer is back in ~5 µs, 45 µs at p99.9).
const MAX_WAIT: Duration = Duration::from_micros(300);

fn copy_cstring(src: &str, dst: &mut [c_char]) {
    let c = CString::new(src).unwrap_or_default();
    let bytes = c.as_bytes_with_nul();
    let too_long = bytes.len() > dst.len();
    for (s, d) in bytes.iter().zip(dst.iter_mut()) {
        *d = *s as c_char;
    }
    if too_long {
        if let Some(last) = dst.last_mut() {
            *last = 0;
        }
    }
}

fn copy_wstring(src: &str, dst: &mut [TChar]) {
    let mut len = 0;
    for (s, d) in src.encode_utf16().zip(dst.iter_mut()) {
        *d = s as TChar;
        len += 1;
    }
    if len < dst.len() {
        dst[len] = 0;
    } else if let Some(last) = dst.last_mut() {
        *last = 0;
    }
}

#[cfg(windows)]
#[no_mangle]
extern "system" fn InitDll() -> bool {
    true
}

#[cfg(windows)]
#[no_mangle]
extern "system" fn ExitDll() -> bool {
    true
}

#[no_mangle]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    ComWrapper::new(Factory)
        .to_com_ptr::<IPluginFactory>()
        .map_or(ptr::null_mut(), |p| p.into_raw())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    /// The app answers one block late once (its thread was held up); after that it answers
    /// at once again. The plugin must go back to playing each block's own mix, not stay a
    /// block behind for the rest of the session.
    #[test]
    fn one_late_answer_does_not_leave_the_mix_a_block_behind() {
        let name = format!("gachi-plugin-test-{}", std::process::id());
        let app = gachi_bridge::AppEnd::create(&name).expect("bridge");
        let mut end = gachi_bridge::PluginEnd::open(&name, 7).expect("plugin end");
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        // the app: hands each block straight back as the mix (so a mix says which block it
        // was made for); the first answer comes 5 ms late
        let worker = std::thread::spawn(move || {
            let mut up = vec![0f32; 8192];
            let mut first = true;
            while !quit.load(Ordering::Relaxed) {
                if !app.wait(20) && app.up_available() == 0 {
                    continue;
                }
                let n = app.read_up(&mut up);
                if n == 0 {
                    continue;
                }
                if std::mem::take(&mut first) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                app.write_down(&up[..n * 2]);
            }
        });
        let n = 256;
        let mut a = Audio {
            sample_rate: 48_000,
            missed: 0,
            own: f32::NAN,
            up: vec![0.0; n * 2],
            down: vec![0.0; n * 2],
        };
        // (the stall spans a few blocks, then the plugin waits again within 8 blocks)
        let mut current = 0;
        let blocks = 40;
        for k in 1..=blocks {
            a.up.fill(k as f32 * 0.05); // (each block marked, within full scale)
            exchange(&mut a, &mut end, n);
            if k > blocks - 20 && a.down.iter().all(|&s| s == k as f32 * 0.05) {
                current += 1;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap();
        assert!(
            current >= 18,
            "{current} of the last 20 blocks played their own mix"
        );
    }

    /// Whatever is in the shared region, the plugin hands the DAW numbers only, and none far
    /// over full scale (a NaN in a DAW's mix bus silences it until restarted).
    #[test]
    fn what_comes_back_is_always_a_number() {
        let name = format!("gachi-plugin-test-nan-{}", std::process::id());
        let app = gachi_bridge::AppEnd::create(&name).expect("bridge");
        let mut end = gachi_bridge::PluginEnd::open(&name, 9).expect("plugin end");
        let n = 64;
        let mut a = Audio {
            sample_rate: 48_000,
            missed: 0,
            own: f32::NAN,
            up: vec![0.0; n * 2],
            down: vec![0.0; n * 2],
        };
        let mut bad = vec![0.25f32; n * 2];
        bad[0] = f32::NAN;
        bad[1] = f32::INFINITY;
        bad[2] = -f32::INFINITY;
        bad[3] = 1e30;
        bad[4] = -1e30;
        app.write_down(&bad);
        exchange(&mut a, &mut end, n);
        assert!(
            a.down.iter().all(|x| x.is_finite() && x.abs() <= 4.0),
            "{:?}",
            &a.down[..6]
        );
        assert_eq!(&a.down[..6], &[0.0, 0.0, 0.0, 4.0, -4.0, 0.25]);
        assert!((0.0..=4.0).contains(&end.own_gain()));
    }
}
