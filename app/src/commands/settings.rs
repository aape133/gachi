//! Reading and changing the settings, and what a change does to a room that is open.

use super::*;

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    state.settings.lock().unwrap().clone()
}

/// Saves settings. In a room, audio changes reopen the device right away (the P2P
/// connections stay up); jitter changes and the network adapters turned off apply live;
/// server/name apply to the next room.
#[tauri::command]
pub async fn update_settings(app: AppHandle, patch: Value) -> Result<Settings, String> {
    let state = app.state::<AppState>();
    let (before, s) = {
        let mut g = state.settings.lock().unwrap();
        let before = g.clone();
        g.apply_patch(&patch)?;
        (before, g.clone())
    };
    state.save_settings();
    let _ = app.emit("settings", &s);

    // (both as JSON once: every key asked about below made them anew, a dozen times a change)
    let (was, now) = (
        serde_json::to_value(&before).ok(),
        serde_json::to_value(&s).ok(),
    );
    let changed =
        |k: &str| was.as_ref().and_then(|v| v.get(k)) != now.as_ref().and_then(|v| v.get(k));
    let mut restart = session::ENGINE_KEYS.iter().any(|k| changed(k));
    // only the input channels changed: switch them live (no device reopen, no gap)
    let input_only = restart
        && session::ENGINE_KEYS
            .iter()
            .all(|k| *k == "inputChannel" || !changed(k));
    if input_only {
        switch_input_live(&state, &s).await;
        restart = false;
    }
    // other outputs of the same device: live as well (not among the keys that reopen it)
    if changed("outputChannel") {
        switch_output_live(&state, &s).await;
    }
    let jitter = changed("jitterMode") || changed("jitterPackets") || changed("jitterStyle");
    if changed("verboseLog") {
        crate::settings::VERBOSE_LOG.store(s.verbose_log, std::sync::atomic::Ordering::Relaxed);
        tracing::info!(full = s.verbose_log, "log detail changed");
    }
    let profile = changed("name") || changed("instrument") || changed("color");
    let metro = changed("metronomeVolume");
    if changed("showNearby") {
        if let Some(sess) = state.session.lock().await.as_mut() {
            sess.show_nearby = s.show_nearby;
            sess.sync_lobby();
        }
    }
    if changed("adaptersOff") {
        if let Some(sess) = state.session.lock().await.as_mut() {
            sess.set_adapters_off(s.adapters_off.clone());
        }
    }
    if restart {
        // the settings screen's preview engine (outside a room) follows device changes too
        restart_preview(&app, &s).await;
    }
    if restart || jitter || profile || metro {
        let self_ui = state.self_ui.lock().unwrap().clone();
        let mut guard = state.session.lock().await;
        if let Some(sess) = guard.as_mut() {
            if metro {
                sess.metronome_volume = s.metronome_volume;
                sess.apply_metronome();
            }
            if profile {
                sess.set_my_track(&s.profile());
                sess.announce_profile(s.profile());
                sess.sync_lobby(); // the nearby list shows the host's name
            }
            if !restart && jitter {
                sess.apply_jitter_settings(&s);
            }
            drop(guard);
            if restart {
                reopen_in_room(&app, &s, self_ui).await?;
            }
            if let Some(sess) = state.session.lock().await.as_ref() {
                let _ = app.emit("stats", json!({ "peers": sess.views() }));
            }
        }
    }
    Ok(s)
}

/// Other input channels of the same device: switched live, in the room and in the settings
/// screen's preview.
pub(super) async fn switch_input_live(state: &AppState, s: &Settings) {
    let input = crate::settings::parse_input(&s.input_channel);
    if let Some(sess) = state.session.lock().await.as_ref() {
        sess.set_input_live(input);
    }
    if let Some(p) = state.preview.lock().await.as_ref() {
        p.engine.set_input(input);
    }
}

/// As [`switch_input_live`], for the outputs the mix is played on.
pub(super) async fn switch_output_live(state: &AppState, s: &Settings) {
    let output = crate::settings::parse_output(&s.output_channel);
    if let Some(sess) = state.session.lock().await.as_ref() {
        sess.set_output_live(output);
    }
    if let Some(p) = state.preview.lock().await.as_ref() {
        p.engine.set_output(output);
    }
}

/// The room's device closed and opened with the new settings, and how it went said.
pub(super) async fn reopen_in_room(
    app: &AppHandle,
    s: &Settings,
    self_ui: crate::view::SelfUi,
) -> Result<(), String> {
    // (with the session let go: the room can be used while the driver closes
    // and opens; see `session::reopen`)
    let (rec, opened) = session::reopen(app, s.clone(), self_ui).await;
    if let Some((session, rec)) = rec {
        let _ = app.emit("recording", recording_event(rec, session));
    }
    match opened {
        Ok(summary) => session::notice(app, gachi_lang::tr!("app.audio_settings_applied", summary)),
        Err(e) => {
            session::notice(app, gachi_lang::tr!("app.e_please_choose", e));
            return Err(e);
        }
    }
    Ok(())
}
