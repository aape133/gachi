use super::*;
use crate::os::now_ms;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A name no other test (or a running gachi) uses.
fn unique() -> String {
    static N: AtomicUsize = AtomicUsize::new(0);
    format!(
        "gachi-bridge-test-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

#[test]
fn the_plugin_finds_no_app_when_none_runs() {
    assert_eq!(PluginEnd::open(&unique(), 1).err(), Some(Error::NotRunning));
}

#[test]
fn blocks_go_up_and_down_in_order_across_threads() {
    let name = unique();
    let app = AppEnd::create(&name).unwrap();
    let mut plugin = PluginEnd::open(&name, 7).unwrap();
    plugin.set_format(48_000, 64);
    assert_eq!(app.format(), (48_000, 64));
    const BLOCKS: u32 = 20_000; // ~150 rings' worth: plenty of wrap-arounds
    let app_thread = std::thread::spawn(move || {
        // echo every frame back, checking the order on the way
        let mut buf = [0f32; 64 * CHANNELS];
        let mut expect = 0u32;
        while expect < BLOCKS * 64 {
            if !app.wait(2000) && app.up_available() == 0 {
                panic!("no block from the plugin at frame {expect}");
            }
            loop {
                let n = app.read_up(&mut buf);
                if n == 0 {
                    break;
                }
                for f in buf[..n * CHANNELS].chunks(CHANNELS) {
                    assert_eq!(f, [expect as f32, -(expect as f32)], "frame {expect}");
                    expect += 1;
                }
                // the way down can be full for a moment (this thread was late and moved a
                // whole ring's worth at once): wait for the plugin to take some
                let mut sent = 0;
                while sent < n {
                    sent += app.write_down(&buf[sent * CHANNELS..n * CHANNELS]);
                    std::thread::yield_now();
                }
            }
        }
        app
    });
    let mut back = 0u32;
    let mut out = [0f32; 64 * CHANNELS];
    let mut take_back = |plugin: &mut PluginEnd, back: &mut u32| {
        let n = plugin.read_down(&mut out);
        for f in out[..n * CHANNELS].chunks(CHANNELS) {
            assert_eq!(f[0], *back as f32);
            *back += 1;
        }
    };
    for b in 0..BLOCKS {
        let block: Vec<f32> = (0..64)
            .flat_map(|i| {
                let v = (b * 64 + i) as f32;
                [v, -v]
            })
            .collect();
        // a real app keeps pace; here the app thread may be descheduled for a while, so
        // keep at most half a ring in flight (neither way can then fill) instead of
        // counting overruns. Fail rather than hang if the app side gave up.
        while (b * 64 - back) as usize > RING_FRAMES / 2 {
            take_back(&mut plugin, &mut back);
            assert!(
                !app_thread.is_finished(),
                "the app side stopped at block {b}"
            );
            std::thread::yield_now();
        }
        assert_eq!(plugin.write_up(&block), 64);
        take_back(&mut plugin, &mut back);
    }
    // the app may still be pushing its last frames down: drain alongside it
    while !app_thread.is_finished() {
        take_back(&mut plugin, &mut back);
        std::thread::yield_now();
    }
    let app = app_thread.join().unwrap();
    while back < BLOCKS * 64 {
        take_back(&mut plugin, &mut back);
    }
    assert_eq!(plugin.overruns, 0);
    assert!(app.plugin_alive() && plugin.app_alive());
}

#[test]
fn one_plugin_instance_at_a_time() {
    let name = unique();
    let _app = AppEnd::create(&name).unwrap();
    let first = PluginEnd::open(&name, 1).unwrap();
    assert_eq!(
        PluginEnd::open(&name, 2).err(),
        Some(Error::Busy),
        "the first is alive"
    );
    drop(first);
    let second = PluginEnd::open(&name, 2).expect("free again once the first is gone");
    // the owner crashed (never dropped): its claim lapses with its heartbeat
    std::mem::forget(second);
    let s = _app.map.shared();
    s.plugin_beat_ms
        .store(now_ms() - STALE_MS - 1, Ordering::Release);
    assert!(!_app.plugin_alive());
    PluginEnd::open(&name, 3).expect("a stale owner is taken over");
}

#[test]
fn a_waiting_instance_is_shown_and_a_replaced_owner_goes_quiet() {
    let name = unique();
    let app = AppEnd::create(&name).unwrap();
    let mut first = PluginEnd::open(&name, 1).unwrap();
    assert!(!app.plugin_waiting());
    assert_eq!(PluginEnd::open(&name, 2).err(), Some(Error::Busy));
    assert!(app.plugin_waiting(), "the app can tell the player");
    // the first one is bypassed for a while: the second takes over
    app.map
        .shared()
        .plugin_beat_ms
        .store(now_ms() - STALE_MS - 1, Ordering::Release);
    let mut second = PluginEnd::open(&name, 2).unwrap();
    assert!(!first.owns() && second.owns());
    // the first comes back from bypass: it must not send into the second's stream
    assert_eq!(first.write_up(&[1.0; 64 * CHANNELS]), 0);
    assert_eq!(second.write_up(&[2.0; 64 * CHANNELS]), 64);
    let mut buf = [0f32; 128 * CHANNELS];
    assert_eq!(app.read_up(&mut buf), 64, "only the owner's block");
    assert_eq!(buf[0], 2.0);
    drop(first); // and leaving does not free the bridge under the second
    assert!(second.owns());
}

#[test]
fn the_app_sets_how_loud_the_plugin_passes_own_sound() {
    let name = unique();
    let app = AppEnd::create(&name).unwrap();
    let plugin = PluginEnd::open(&name, 1).unwrap();
    assert_eq!(plugin.own_gain(), 1.0, "unity until the app says otherwise");
    app.set_own_gain(0.5);
    assert_eq!(plugin.own_gain(), 0.5);
    app.set_own_gain(f32::NAN);
    assert_eq!(plugin.own_gain(), 0.0);
}

#[test]
fn another_layout_version_is_refused() {
    let name = unique();
    let app = AppEnd::create(&name).unwrap();
    app.map
        .shared()
        .version
        .store(VERSION + 1, Ordering::Relaxed);
    assert_eq!(
        PluginEnd::open(&name, 1).err(),
        Some(Error::Version {
            theirs: VERSION + 1,
            ours: VERSION
        })
    );
}

#[test]
fn a_stalled_app_costs_dropped_frames_not_a_blocked_plugin() {
    let name = unique();
    let app = AppEnd::create(&name).unwrap();
    let mut plugin = PluginEnd::open(&name, 1).unwrap();
    let block = [0.5f32; 64 * CHANNELS];
    // the app reads nothing for longer than the ring holds
    let blocks = RING_FRAMES / 64 + 10;
    for _ in 0..blocks {
        plugin.write_up(&block);
    }
    assert_eq!(plugin.overruns, 10 * 64);
    // when it comes back it skips to the newest sound instead of playing 170 ms late
    assert_eq!(app.skip_up_to_latest(128), RING_FRAMES - 128);
    assert_eq!(app.up_available(), 128);
}

#[test]
fn an_app_restart_takes_the_region_back() {
    let name = unique();
    let app = AppEnd::create(&name).unwrap();
    let mut plugin = PluginEnd::open(&name, 1).unwrap();
    plugin.write_up(&[1.0; 64 * CHANNELS]);
    drop(app); // the plugin still holds the region open
    let app = AppEnd::create(&name).expect("same layout: taken back");
    assert_eq!(app.up_available(), 0, "what was sent while away is stale");
    plugin.write_up(&[2.0; 64 * CHANNELS]);
    let mut buf = [0f32; 64 * CHANNELS];
    assert_eq!(app.read_up(&mut buf), 64);
    assert_eq!(buf[0], 2.0);
}
