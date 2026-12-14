//! The block exchange with a stand-in app on the other end of a real bridge.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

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

/// Two instances (two tracks): the one that has lost the bridge to the other passes its
/// sound through and leaves the format the owner gave alone.
#[test]
fn an_instance_that_lost_the_bridge_passes_its_sound_through() {
    let name = format!("gachi-plugin-test-owner-{}", std::process::id());
    let app = gachi_bridge::AppEnd::create(&name).expect("bridge");
    let first = Core::new();
    first.setup(48_000.0, 64);
    *first.link.end.lock().unwrap() =
        Some(gachi_bridge::PluginEnd::open(&name, 1).expect("plugin end"));
    let input = [vec![0.3f32; 64], vec![-0.3f32; 64]];
    let mut output = [vec![0f32; 64], vec![0f32; 64]];
    let process = |core: &Core, output: &mut [Vec<f32>; 2]| {
        let ins = [input[0].as_ptr(), input[1].as_ptr()];
        let outs = [output[0].as_mut_ptr(), output[1].as_mut_ptr()];
        unsafe { core.process(ins.as_ptr(), 2, outs.as_ptr(), 2, 64, false, false, true) }
    };
    process(&first, &mut output);
    assert_eq!(app.format(), (48_000, 64));
    // the first one stops a moment (bypassed): another track's instance takes over
    std::thread::sleep(Duration::from_millis(gachi_bridge::STALE_MS + 200));
    let second = gachi_bridge::PluginEnd::open(&name, 2).expect("taken over");
    second.set_format(44_100, 128);
    // the first one plays again, before its background thread has let the bridge go
    output[0].fill(9.0);
    let did = process(&first, &mut output);
    assert_eq!(did, Outcome::Passed);
    assert_eq!(output[0], input[0], "its own sound, as it is");
    assert_eq!(app.format(), (44_100, 128), "the owner's format stays");
    drop(second);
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
