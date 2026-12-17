use gachi_engine::{EngineConfig, HostChoice, InputChannels};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The deployed connection server (Cloudflare Worker, see `worker/`). For local testing
/// against `wrangler dev`, run the app with `GACHI_SERVER=127.0.0.1:8787`.
pub const DEFAULT_SERVER: &str = "gachi.band";

/// Same shape as the UI's settings object (camelCase).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// ASIO driver name, "" = the first ASIO driver
    pub device: String,
    pub sample_rate: u32,
    pub buffer_size: u32,
    pub input_channel: String,
    /// the two outputs of the device the mix is played on, 1-based: "1-2", "3-4"
    /// (files from before 0.10.1 lack it: the first two, as it always was)
    #[serde(default = "default_output")]
    pub output_channel: String,
    pub quality: String,
    pub packet_size: u16,
    pub jitter_mode: String,
    pub jitter_packets: u32,
    /// "": not picked yet (a first run; no room without one, the home screen asks)
    pub name: String,
    /// the name is the person's own. Files from before 0.7.3 lack this: there a first run
    /// was saved under a stand-in ("나", "Me"...), which could not be told from the same
    /// word typed in. Such a file loses a stand-in name once (see `load`).
    #[serde(default = "yes")]
    pub own_name: bool,
    pub instrument: String,
    /// my colour: an index into `gachi_proto::signal::COLOR_HUES` (picked at random on the
    /// first run, changed by clicking one's own avatar)
    #[serde(default)]
    pub color: Option<u8>,
    /// connection server: `host[:port]`, `https://…` or `ws://…` (see signal::Endpoint)
    pub server: String,
    /// metronome click volume, 0–100 (only you hear the click)
    #[serde(default = "default_metro_volume")]
    pub metronome_volume: f32,
    /// ask the router (UPnP) to forward our UDP port while in a room
    #[serde(default = "yes")]
    pub upnp: bool,
    /// use the UDP port `port` for direct connections (forwarded on the router by hand,
    /// where UPnP is missing or off); off: any port the system gives, as before
    #[serde(default)]
    pub fixed_port: bool,
    #[serde(default = "default_port")]
    pub port: u16,
    /// "system", "light" or "dark"
    #[serde(default = "default_theme")]
    pub theme: String,
    /// show our open room to people on the same network (their home screen lists it)
    #[serde(default = "yes")]
    pub show_nearby: bool,
    /// "device": gachi opens the ASIO interface itself; "daw": the DAW owns it and the gachi
    /// plugin hands the sound over (DAW mode)
    #[serde(default = "default_connection")]
    pub connection: String,
    /// what the automatic jitter buffer favours: "fast" (less delay, more short concealed
    /// gaps on a link that stalls), "balanced", "steady" (the other way round)
    #[serde(default = "default_jitter_style")]
    pub jitter_style: String,
    /// the window draws with the graphics card (WebView2's GPU acceleration). Off if the
    /// screen flickers or breaks up; takes effect at the next start. Encryption's AES in
    /// hardware is the CPU's and unaffected.
    #[serde(default = "yes")]
    pub gpu: bool,
    /// the log file in full: connection figures every 2 s and the developer's detail
    /// (else every 30 s, and events only). For looking into a problem; off unless asked.
    #[serde(default)]
    pub verbose_log: bool,
    /// at startup, ask GitHub once whether a newer version is out (nothing is downloaded;
    /// the home screen only says so)
    #[serde(default = "yes")]
    pub check_updates: bool,
    /// recordings: "wav" (uncompressed) or "flac" (lossless, smaller)
    #[serde(default = "default_rec_format")]
    pub rec_format: String,
    /// WAV: 16, 24 or 32 (float); FLAC: 16 or 24
    #[serde(default = "default_rec_bits")]
    pub rec_bits: u32,
    /// also one file of everyone together, as heard here
    #[serde(default = "yes")]
    pub rec_mix: bool,
    /// the folder recordings go to, as picked in Windows' own picker (see
    /// `pick_recordings_folder`); "" = the default, Documents\gachi\<the language's name>
    #[serde(default)]
    pub rec_dir: String,
    /// how the sound is encrypted: "hardware" (AES-256-GCM with whoever has AES in the
    /// processor too, else ChaCha20-Poly1305) or "software" (ChaCha20-Poly1305 with
    /// everybody). As strong either way; from the next room on
    #[serde(default = "default_cipher")]
    pub cipher: String,
    /// the app's language: "ko", "en", "ja", or "auto" (Windows' display language)
    #[serde(default = "default_language")]
    pub language: String,
    /// the network adapters gachi does not connect through, by the names Windows shows
    /// ("Tailscale", "Wi-Fi"): the ones unticked in the settings' list. None: all are
    /// used, as before there was a list (see `gachi_net::adapters`)
    #[serde(default)]
    pub adapters_off: Vec<String>,
}

/// No more adapters than this are kept turned off, and no name longer than this (what a
/// PC has is a handful, with names of a few words).
const ADAPTERS_OFF_MAX: usize = 32;
const ADAPTER_NAME_MAX: usize = 256;

/// The adapters turned off, as they are kept: each name once, none empty, within the
/// limits above.
fn tidy_adapters(names: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        if !n.trim().is_empty()
            && n.chars().count() <= ADAPTER_NAME_MAX
            && !out.contains(&n)
            && out.len() < ADAPTERS_OFF_MAX
        {
            out.push(n);
        }
    }
    out
}

fn default_cipher() -> String {
    "hardware".into()
}

fn default_language() -> String {
    "auto".into()
}

fn default_rec_format() -> String {
    "wav".into()
}

fn default_rec_bits() -> u32 {
    16
}

/// The log is written in full (see `Settings::verbose_log`; read by the log filter and by
/// the session's periodic figures).
pub static VERBOSE_LOG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn default_jitter_style() -> String {
    "balanced".into()
}

fn default_connection() -> String {
    "device".into()
}

fn default_theme() -> String {
    // (until the theme button is first used: whatever Windows is set to)
    "system".into()
}

fn yes() -> bool {
    true
}

/// The fixed port's default: no IANA entry, clear of the games' and Steam's, below the
/// range Windows hands out for the moment (49152 up), where the automatic one comes from.
pub const DEFAULT_PORT: u16 = 24620;

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_metro_volume() -> f32 {
    60.0
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device: String::new(),
            sample_rate: 48_000,
            buffer_size: 64,
            input_channel: "1-2".into(),
            output_channel: default_output(),
            // 16 bit unless picked otherwise: two thirds of the upload, which is what most
            // connections are short of; 24 bit is for those who want it
            quality: "pcm16".into(),
            // automatic: as long as the device's block (see gachi_engine::auto_packet_frames)
            packet_size: 0,
            jitter_mode: "auto".into(),
            jitter_packets: 3,
            name: String::new(),
            own_name: true,
            instrument: gachi_lang::tr!("settings.default_instrument"),
            color: None,
            // the connection server (Cloudflare Worker); GACHI_SERVER overrides it
            server: std::env::var("GACHI_SERVER").unwrap_or_else(|_| DEFAULT_SERVER.into()),
            metronome_volume: default_metro_volume(),
            upnp: true,
            fixed_port: false,
            port: DEFAULT_PORT,
            theme: default_theme(),
            show_nearby: true,
            connection: default_connection(),
            jitter_style: default_jitter_style(),
            gpu: true,
            verbose_log: false,
            check_updates: true,
            rec_format: default_rec_format(),
            rec_bits: default_rec_bits(),
            rec_mix: true,
            rec_dir: String::new(),
            cipher: default_cipher(),
            language: default_language(),
            adapters_off: Vec::new(),
        }
    }
}

/// Keys that are not saved: the connection server always comes from the build (or
/// GACHI_SERVER), so an update can move everyone to a new server.
const NOT_SAVED: &[&str] = &["server"];

impl Settings {
    /// Saved settings on top of the defaults (unknown or broken entries are ignored).
    pub fn load(path: &Path) -> Settings {
        let mut s = Settings::default();
        let mut old_name = false;
        if let Ok(text) = std::fs::read_to_string(path) {
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(mut v) => {
                    if let Some(obj) = v.as_object_mut() {
                        old_name = !obj.contains_key("ownName");
                        NOT_SAVED.iter().for_each(|k| {
                            obj.remove(*k);
                        });
                    }
                    // (the file's own: a folder picked is read back, see `merge`)
                    if let Err(e) = s.merge(&v, false) {
                        tracing::warn!("settings file ignored: {e}");
                    }
                }
                Err(e) => tracing::warn!("settings file unreadable: {e}"),
            }
        }
        // a file from before names were one's own: the stand-in of any language is no name
        if old_name {
            let stand_in = |c| gachi_lang::with(c, || gachi_lang::text("settings.default_name"));
            if gachi_lang::languages().any(|c| stand_in(c) == s.name) {
                s.name.clear();
            }
            s.own_name = true;
            let _ = s.save(path);
        }
        // only uncompressed PCM is left (anything else, like an old "opus", becomes the default)
        if s.quality != "pcm16" && s.quality != "pcm24" {
            s.quality = Settings::default().quality;
        }
        if s.cipher != "software" {
            s.cipher = default_cipher();
        }
        if s.connection != "daw" {
            s.connection = default_connection();
        }
        // a colour of one's own from the first run on (kept: written back at once)
        let n = gachi_proto::signal::COLOR_HUES.len();
        if s.color.is_none_or(|c| c as usize >= n) {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos());
            s.color = Some((nanos as usize % n) as u8);
            let _ = s.save(path);
        }
        s
    }

    /// How we show to the room.
    pub fn profile(&self) -> gachi_proto::signal::Profile {
        // (the home screen lets nobody in without a name; were one to get by, the others
        // would still see somebody)
        let name = if self.name.trim().is_empty() {
            gachi_lang::tr!("settings.default_name")
        } else {
            self.name.clone()
        };
        gachi_proto::signal::Profile {
            name,
            instrument: self.instrument.clone(),
            color: self.color,
        }
    }

    /// Writes the settings (atomically: a crash mid-write cannot leave a broken file).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut v = serde_json::to_value(self).map_err(std::io::Error::other)?;
        if let Some(obj) = v.as_object_mut() {
            NOT_SAVED.iter().for_each(|k| {
                obj.remove(*k);
            });
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(&v).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(tmp, path)
    }

    /// Merges known keys from a partial JSON object (what the UI sends).
    pub fn apply_patch(&mut self, patch: &serde_json::Value) -> Result<(), String> {
        self.merge(patch, true)
    }

    /// Merges known keys from a partial JSON object: the page's (`from_page`), or the
    /// settings file's.
    fn merge(&mut self, patch: &serde_json::Value, from_page: bool) -> Result<(), String> {
        let mut v = serde_json::to_value(&*self).map_err(|e| e.to_string())?;
        if let (Some(obj), Some(p)) = (v.as_object_mut(), patch.as_object()) {
            for (k, val) in p {
                // the connection server comes from the build only: the UI cannot point the
                // app at another one (nor could a script that got into the page)
                // the recordings' folder is one picked in Windows' own picker, or none (the
                // default): not a path the page names. (The file's is the one picked: read
                // back, or the app forgot it at each start.)
                if from_page && k == "recDir" && val.as_str() != Some("") {
                    continue;
                }
                if obj.contains_key(k) && !NOT_SAVED.contains(&k.as_str()) {
                    obj.insert(k.clone(), val.clone());
                }
            }
        }
        *self = serde_json::from_value(v)
            .map_err(|e| gachi_lang::tr!("settings.invalid_setting_e", e))?;
        self.adapters_off = tidy_adapters(std::mem::take(&mut self.adapters_off));
        gachi_lang::choose(&self.language);
        Ok(())
    }

    /// How recordings are made (see `gachi_engine::RecFormat`).
    pub fn rec_format(&self) -> gachi_engine::RecFormat {
        gachi_engine::RecFormat::from_settings(&self.rec_format, self.rec_bits)
    }

    /// DAW mode: the DAW owns the interface, the gachi plugin hands the sound over.
    pub fn daw_mode(&self) -> bool {
        self.connection == "daw"
    }

    pub fn engine_config(&self) -> EngineConfig {
        let device = (!self.device.is_empty()).then(|| self.device.clone());
        EngineConfig {
            host: if self.daw_mode() {
                HostChoice::Daw
            } else {
                HostChoice::Asio
            },
            input_device: device.clone(),
            output_device: device,
            sample_rate: self.sample_rate,
            buffer_size: self.buffer_size,
            packet_frames: self.packet_size,
            input: parse_input(&self.input_channel),
            output: parse_output(&self.output_channel),
        }
    }
}

/// Input routing from the UI's value (1-based channel numbers):
/// `"3"` mono, `"3-4"` stereo pair, `"1+5-6"` channel 1 (mic, centered) plus pair 5/6.
pub fn parse_input(s: &str) -> InputChannels {
    let ch = |t: &str| {
        t.trim()
            .parse::<usize>()
            .ok()
            .filter(|&n| n >= 1)
            .map(|n| n - 1)
    };
    let pair = |t: &str| {
        let (a, b) = t.split_once('-')?;
        Some((ch(a)?, ch(b)?))
    };
    let parsed = match s.split_once('+') {
        Some((m, p)) => ch(m)
            .zip(pair(p))
            .map(|(mono, pair)| InputChannels::Mix { mono, pair }),
        None if s.contains('-') => pair(s).map(|(a, b)| InputChannels::Stereo(a, b)),
        None => ch(s).map(InputChannels::Mono),
    };
    parsed.unwrap_or(InputChannels::Stereo(0, 1))
}

fn default_output() -> String {
    "1-2".into()
}

/// The output pair from the UI's value (1-based channel numbers, `"3-4"`), 0-based. What
/// cannot be read is the first two.
pub fn parse_output(s: &str) -> (usize, usize) {
    let ch = |t: &str| {
        t.trim()
            .parse::<usize>()
            .ok()
            .filter(|&n| n >= 1)
            .map(|n| n - 1)
    };
    s.split_once('-')
        .and_then(|(a, b)| ch(a).zip(ch(b)))
        .filter(|(a, b)| a != b)
        .unwrap_or((0, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The recordings' folder: picked in Windows' picker only. The page can put it back to
    /// the default, not name another (a script that got into it would choose where files
    /// are written).
    #[test]
    fn the_recordings_folder_is_not_named_by_the_page() {
        let mut s = Settings::default();
        assert_eq!(s.rec_dir, "", "the default folder at first");
        s.apply_patch(&serde_json::json!({ "recDir": "C:\\Windows", "recMix": false }))
            .unwrap();
        assert_eq!(s.rec_dir, "", "not named by the page");
        assert!(!s.rec_mix, "the rest of the change still holds");
        s.rec_dir = "D:\\Jam".into();
        s.apply_patch(&serde_json::json!({ "recDir": "" })).unwrap();
        assert_eq!(s.rec_dir, "", "back to the default");
    }

    #[test]
    fn saves_and_loads_without_the_server() {
        let dir = std::env::temp_dir().join(format!("gachi-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        let s = Settings {
            name: "민지".into(),
            theme: "light".into(),
            server: "somewhere.else:1".into(),
            rec_dir: "D:\\녹음".into(),
            ..Settings::default()
        };
        s.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("somewhere.else"), "server is not saved");
        let back = Settings::load(&path);
        assert_eq!((back.name.as_str(), back.theme.as_str()), ("민지", "light"));
        assert_eq!(
            back.rec_dir, "D:\\녹음",
            "the folder picked, at the next start too"
        );
        assert_eq!(back.server, Settings::default().server);
        std::fs::write(&path, "{ broken").unwrap();
        assert_eq!(
            Settings::load(&path).name,
            Settings::default().name,
            "broken file → defaults"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn an_old_stand_in_name_is_dropped_once_and_a_typed_one_stays() {
        let dir = std::env::temp_dir().join(format!("gachi-settings-name-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        assert_eq!(Settings::default().name, "", "a first run has no name");
        // a file from before: the stand-in of any language is no name, a real one is kept
        for (saved, kept) in [("나", ""), ("Me", ""), ("민지", "민지")] {
            std::fs::write(
                &path,
                serde_json::json!({ "name": saved, "theme": "light" }).to_string(),
            )
            .unwrap();
            let s = Settings::load(&path);
            assert_eq!(
                (s.name.as_str(), s.theme.as_str()),
                (kept, "light"),
                "{saved}"
            );
            assert!(
                std::fs::read_to_string(&path).unwrap().contains("ownName"),
                "written back"
            );
        }
        // typed in since: one's own, whatever the word
        let mut s = Settings::load(&path);
        s.apply_patch(&serde_json::json!({ "name": "나" })).unwrap();
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path).name, "나");
        // nobody shows to the others without a name
        assert!(!Settings::default().profile().name.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn the_connection_mode_picks_the_engine_host() {
        let mut s = Settings::default();
        assert_eq!(s.engine_config().host, HostChoice::Asio);
        s.apply_patch(&serde_json::json!({ "connection": "daw" }))
            .unwrap();
        assert!(s.daw_mode());
        assert_eq!(s.engine_config().host, HostChoice::Daw);
    }

    #[test]
    fn the_ui_cannot_change_the_server() {
        let mut s = Settings::default();
        s.apply_patch(&serde_json::json!({ "server": "evil.example:1", "name": "민지" }))
            .unwrap();
        assert_eq!(s.server, Settings::default().server);
        assert_eq!(s.name, "민지", "other keys still apply");
    }

    #[test]
    fn parses_input_routing() {
        assert_eq!(parse_input("2"), InputChannels::Mono(1));
        assert_eq!(parse_input("1-2"), InputChannels::Stereo(0, 1));
        assert_eq!(parse_input("5-6"), InputChannels::Stereo(4, 5));
        assert_eq!(
            parse_input("1+5-6"),
            InputChannels::Mix {
                mono: 0,
                pair: (4, 5)
            }
        );
        assert_eq!(parse_input("0"), InputChannels::Stereo(0, 1), "1-based");
        assert_eq!(parse_input("x"), InputChannels::Stereo(0, 1));
        assert_eq!(parse_output("1-2"), (0, 1));
        assert_eq!(parse_output("5-6"), (4, 5));
        for odd in ["", "3", "0-1", "2-2", "x-y"] {
            assert_eq!(parse_output(odd), (0, 1), "{odd:?}");
        }
        // a settings file from before the output could be picked
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        old.as_object_mut().unwrap().remove("outputChannel");
        let read: Settings = serde_json::from_value(old).unwrap();
        assert_eq!(read.output_channel, "1-2");
    }

    #[test]
    fn patch_merges_known_keys_only() {
        let mut s = Settings::default();
        s.apply_patch(&serde_json::json!({ "bufferSize": 32, "name": "지민", "bogus": 1 }))
            .unwrap();
        assert_eq!((s.buffer_size, s.name.as_str()), (32, "지민"));
        assert!(s
            .apply_patch(&serde_json::json!({ "bufferSize": "big" }))
            .is_err());
    }

    /// The network adapters turned off: none at first and in a file from before there was
    /// a list (every adapter is used, as it was); the names the page sends are kept once
    /// each, and come back from the file.
    #[test]
    fn adapters_turned_off_are_kept_by_name() {
        let mut s = Settings::default();
        assert!(s.adapters_off.is_empty());
        let mut old = serde_json::to_value(&s).unwrap();
        old.as_object_mut().unwrap().remove("adaptersOff");
        let read: Settings = serde_json::from_value(old).unwrap();
        assert!(read.adapters_off.is_empty());

        s.apply_patch(
            &serde_json::json!({ "adaptersOff": ["Tailscale", "", "Wi-Fi 2", "Tailscale", "  "] }),
        )
        .unwrap();
        assert_eq!(s.adapters_off, ["Tailscale", "Wi-Fi 2"]);
        let dir = std::env::temp_dir().join(format!("gachi-adapters-{}", std::process::id()));
        let path = dir.join("settings.json");
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path).adapters_off, ["Tailscale", "Wi-Fi 2"]);
        let _ = std::fs::remove_dir_all(&dir);

        // not a list of names: refused, and what was there stays
        assert!(s
            .apply_patch(&serde_json::json!({ "adaptersOff": "Tailscale" }))
            .is_err());
        assert_eq!(s.adapters_off.len(), 2);
        // more than a PC has, or a name no adapter has: left out
        let many: Vec<String> = (0..100).map(|i| format!("adapter {i}")).collect();
        s.apply_patch(&serde_json::json!({ "adaptersOff": many }))
            .unwrap();
        assert_eq!(s.adapters_off.len(), ADAPTERS_OFF_MAX);
        s.apply_patch(
            &serde_json::json!({ "adaptersOff": ["x".repeat(ADAPTER_NAME_MAX + 1), "ok"] }),
        )
        .unwrap();
        assert_eq!(s.adapters_off, ["ok"]);
        s.apply_patch(&serde_json::json!({ "adaptersOff": [] }))
            .unwrap();
        assert!(s.adapters_off.is_empty());
    }
}
