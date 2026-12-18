use cpal::traits::{DeviceTrait, HostTrait};

/// Device as shown in the UI. `id` is the device name (what cpal can look up).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub label: String,
    pub has_input: bool,
    pub has_output: bool,
    /// input channels (0 for output-only devices)
    pub inputs: u16,
    /// the driver's names for the input channels, e.g. "Analog In 1", "Loopback 1 L"
    /// (ASIO only; empty when unknown)
    pub input_names: Vec<String>,
    /// output channels (0 for input-only devices)
    pub outputs: u16,
    /// the driver's names for the output channels, e.g. "Line 3", "Phones 2 L" (ASIO only;
    /// empty when unknown)
    pub output_names: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostChoice {
    /// Steinberg ASIO (Windows, `asio` feature): the one way to a device of our own. Windows'
    /// own sound system (WASAPI) is not used, not even when no ASIO driver is there.
    Asio,
    /// DAW mode: no device of our own. The DAW owns the interface; the gachi plugin hands
    /// each block over the same-PC bridge and plays back what we mix (Windows).
    Daw,
}

/// The ASIO host. `None` in a build without ASIO, or when ASIO cannot be had: there is
/// then no device (nothing else is fallen back to).
pub(crate) fn asio_host() -> Option<cpal::Host> {
    #[cfg(all(windows, feature = "asio"))]
    match cpal::host_from_id(cpal::HostId::Asio) {
        Ok(h) => return Some(h),
        Err(e) => tracing::warn!("ASIO unavailable: {e}"),
    }
    None
}

/// Whether this build can talk to ASIO drivers.
pub const ASIO_AVAILABLE: bool = cfg!(all(windows, feature = "asio"));

/// What the last listing of the ASIO drivers found (and the first driver's input channels):
/// given out again while an engine of ours has a driver open, when no driver may be loaded
/// to ask (see `host_thread::Kept::busy`; listing loads every driver in turn).
static LISTED: std::sync::Mutex<Option<(Vec<DeviceInfo>, u16)>> = std::sync::Mutex::new(None);

/// The ASIO drivers and the first one's input channels, on the ASIO thread: asked anew
/// while no engine runs, else as last found. `None`: an engine runs and nothing was found
/// before (the program just started and is reading its device): to be asked again shortly.
fn asio_listing() -> Option<(Vec<DeviceInfo>, u16)> {
    crate::host_thread::run(crate::host_thread::SLOW, |kept| {
        listing_now(&LISTED, kept.busy(), || {
            let first = asio_host()
                .and_then(|h| h.default_input_device())
                .map(|d| input_channels(&d))
                .unwrap_or(0);
            let found = list_on_this_thread();
            // (how many, not their names: the one opened is named when it is)
            tracing::info!(
                count = found.len(),
                first_inputs = first,
                "ASIO drivers listed"
            );
            (found, first)
        })
    })
    .flatten()
}

/// One listing, on the ASIO thread: `ask` loads every driver in turn (not while an engine
/// of ours has one open: `busy`), and what it finds is kept in `last`.
///
/// `last` is held to be read or written, and let go while the drivers are asked. A driver
/// that never answers keeps this thread for good. Whoever waits for the listing gives up
/// after a while (`host_thread::run`), but `default_input_channels` reads the last listing
/// from its caller's own thread: with it held here, that one waited for ever, the page's
/// list of devices never came, and asking again did not bring it either.
fn listing_now(
    last: &std::sync::Mutex<Option<(Vec<DeviceInfo>, u16)>>,
    busy: bool,
    ask: impl FnOnce() -> (Vec<DeviceInfo>, u16),
) -> Option<(Vec<DeviceInfo>, u16)> {
    if busy {
        return while_open(&last.lock().unwrap_or_else(|e| e.into_inner()));
    }
    let found = ask();
    *last.lock().unwrap_or_else(|e| e.into_inner()) = Some(found.clone());
    Some(found)
}

/// What is given out while an engine of ours has a driver open (no driver may be loaded to
/// ask then): the last listing, unless it found none. It could not be so, with one open:
/// it was taken while the driver was held elsewhere (by the gachi an installer had just
/// closed). `None`: to be asked again once the engine has closed.
fn while_open(listed: &Option<(Vec<DeviceInfo>, u16)>) -> Option<(Vec<DeviceInfo>, u16)> {
    listed.clone().filter(|(found, _)| !found.is_empty())
}

/// (waits out an engine that is open for a moment: the home screen's reading of the device
/// at start lasts under 2 s)
fn asio_listing_soon() -> (Vec<DeviceInfo>, u16) {
    for _ in 0..15 {
        if let Some(l) = asio_listing() {
            return l;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    tracing::warn!("ASIO drivers: one stayed open for 3 s with none listed before it; none given");
    Default::default()
}

pub fn list_devices(choice: HostChoice) -> Vec<DeviceInfo> {
    // ASIO drivers belong to the thread that loads them: always use the ASIO thread
    if choice == HostChoice::Asio && ASIO_AVAILABLE {
        return asio_listing_soon().0;
    }
    // (DAW mode, or a build without ASIO: no devices of our own)
    Vec::new()
}

fn list_on_this_thread() -> Vec<DeviceInfo> {
    let Some(host) = asio_host() else {
        return Vec::new();
    };
    let mut out: Vec<DeviceInfo> = Vec::new();
    // (one side of a device at a time: `channels` are that side's count and names)
    let mut add = |name: String, input: bool, channels: u16, names: Vec<String>| {
        let at = match out.iter().position(|d| d.id == name) {
            Some(at) => at,
            None => {
                out.push(DeviceInfo {
                    label: name.clone(),
                    id: name,
                    has_input: false,
                    has_output: false,
                    inputs: 0,
                    input_names: Vec::new(),
                    outputs: 0,
                    output_names: Vec::new(),
                });
                out.len() - 1
            }
        };
        let d = &mut out[at];
        if input {
            d.has_input = true;
            d.inputs = d.inputs.max(channels);
            if d.input_names.is_empty() {
                d.input_names = names;
            }
        } else {
            d.has_output = true;
            d.outputs = d.outputs.max(channels);
            if d.output_names.is_empty() {
                d.output_names = names;
            }
        }
    };
    if let Ok(devs) = host.input_devices() {
        for d in devs {
            if let Some(n) = name_of(&d) {
                let inputs = input_channels(&d);
                // cpal has just loaded this device's driver: ask it for the channel names
                add(n, true, inputs, asio_channel_names(inputs, true));
            }
        }
    }
    if let Ok(devs) = host.output_devices() {
        for d in devs {
            if let Some(n) = name_of(&d) {
                let outputs = output_channels(&d);
                // (as above: the driver cpal has just loaded)
                add(n, false, outputs, asio_channel_names(outputs, false));
            }
        }
    }
    out
}

/// Input channels of the host's default input device (what "system default" means).
pub fn default_input_channels(choice: HostChoice) -> u16 {
    if choice == HostChoice::Asio && ASIO_AVAILABLE {
        // (as the last listing found it: asked for right after one, and every driver is
        // loaded once then, not twice)
        let listed = LISTED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|l| l.1);
        return listed.unwrap_or_else(|| asio_listing_soon().1);
    }
    0
}

// The ASIO SDK's own functions are called by their C names below: SDK 2.3.5 (the one
// scripts/fetch_asio_sdk.py pins) declares them `extern "C"`. Up to 2.3.4 they were C++
// functions, under C++'s decorated names; built against such an SDK, the app would not link.

/// Names of the loaded ASIO driver's input (or output) channels (call on the ASIO thread,
/// right after cpal touched the device, so that driver is the loaded one).
#[cfg(all(windows, feature = "asio"))]
fn asio_channel_names(n: u16, input: bool) -> Vec<String> {
    /// `ASIOChannelInfo` (asio.h; every field an `ASIOInt32` but the name)
    #[repr(C)]
    struct ChannelInfo {
        channel: i32,
        is_input: i32,
        is_active: i32,
        channel_group: i32,
        sample_type: i32,
        name: [std::os::raw::c_char; 32],
    }
    unsafe extern "C" {
        // asio.cpp (ASIO SDK, compiled into asio-sys, whose own bindings of it are private;
        // see the note above)
        fn ASIOGetChannelInfo(info: *mut ChannelInfo) -> i32;
    }
    let mut names = Vec::with_capacity(n as usize);
    for ch in 0..n as i32 {
        let mut info = ChannelInfo {
            channel: ch,
            is_input: input as i32,
            is_active: 0,
            channel_group: 0,
            sample_type: 0,
            name: [0; 32],
        };
        // SAFETY: plain C call on the thread that owns the loaded driver; `info` is a valid,
        // initialized struct of the SDK's layout that it fills in (the name is
        // NUL-terminated within its 32 bytes).
        let ok = unsafe { ASIOGetChannelInfo(&mut info) } == 0;
        if !ok {
            return Vec::new();
        }
        let bytes: Vec<u8> = info
            .name
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .collect();
        names.push(driver_text(&bytes, CP_SYSTEM).trim().to_string());
    }
    names
}

#[cfg(not(all(windows, feature = "asio")))]
fn asio_channel_names(_n: u16, _input: bool) -> Vec<String> {
    Vec::new()
}

/// The driver's control panel is open (some drivers do not return from `ASIOControlPanel`
/// until it is closed): their silence then is no hang, and the driver checks wait.
static PANEL_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn panel_open() -> bool {
    PANEL_OPEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether the ASIO control panel we opened is still up, as far as we can tell (for
/// diagnostics).
pub fn asio_panel_open() -> bool {
    panel_open()
}

/// Opens the loaded ASIO driver's own control panel (buffer size, sample rate, routing: the
/// settings gachi follows but never changes itself). Needs a driver loaded, i.e. an engine
/// on it (the settings screen opens one). Returns once the panel is up; a panel the driver
/// keeps modal stays open in the background.
#[cfg(all(windows, feature = "asio"))]
pub fn open_asio_control_panel() -> Result<(), String> {
    use std::sync::atomic::Ordering::Relaxed;
    unsafe extern "C" {
        // asio.cpp (ASIO SDK, compiled into asio-sys); asio-sys binds the rest, not this one
        fn ASIOControlPanel() -> i32;
    }
    const ASE_NOT_PRESENT: i32 = -1000;
    if crate::host_thread::stuck() {
        return Err(gachi_lang::tr!("audio.asio_driver_not"));
    }
    PANEL_OPEN.store(true, Relaxed);
    let r = crate::host_thread::run(std::time::Duration::from_secs(2), |_| {
        // SAFETY: a plain call into the driver loaded on this (the ASIO) thread
        let e = unsafe { ASIOControlPanel() };
        PANEL_OPEN.store(false, Relaxed);
        e
    });
    match r {
        Some(0) | Some(0x3f4847a0) => Ok(()),
        Some(ASE_NOT_PRESENT) => Err(gachi_lang::tr!("audio.asio_device_not")),
        Some(e) => Err(gachi_lang::tr!("audio.driver_couldnt_open", e)),
        // still open: this driver keeps its panel modal until it is closed
        None => Ok(()),
    }
}

#[cfg(not(all(windows, feature = "asio")))]
pub fn open_asio_control_panel() -> Result<(), String> {
    Err(gachi_lang::tr!("audio.build_does_not"))
}

/// The loaded ASIO driver's own (input, output) latency in frames: what it adds beyond our
/// callbacks (its buffer, safety offset, USB transfer, often its converters too), as it
/// reports it. `None` when it does not tell. Call on the ASIO thread with streams running.
#[cfg(all(windows, feature = "asio"))]
pub(crate) fn asio_latencies() -> Option<(u32, u32)> {
    unsafe extern "C" {
        // asio.cpp (ASIO SDK, compiled into asio-sys); asio-sys's binding of it is private
        fn ASIOGetLatencies(input: *mut i32, output: *mut i32) -> i32;
    }
    let (mut i, mut o) = (0i32, 0i32);
    // SAFETY: a plain query to the loaded driver on its thread; both pointers are locals
    let ok = unsafe { ASIOGetLatencies(&mut i, &mut o) } == 0;
    (ok && i > 0 && o > 0).then_some((i as u32, o as u32))
}

#[cfg(not(all(windows, feature = "asio")))]
pub(crate) fn asio_latencies() -> Option<(u32, u32)> {
    None
}

/// What the loaded ASIO driver runs now.
pub(crate) struct DriverNow {
    pub rate: u32,
    /// preferred buffer size (frames)
    pub pref: u32,
    /// (input, output) latency it reports now (frames), if it tells
    pub latency: Option<(u32, u32)>,
}

/// The loaded ASIO driver's current settings ([`DriverNow`]).
#[cfg(all(windows, feature = "asio"))]
/// `Err` when the driver does not answer within a second (it hangs).
pub(crate) fn asio_driver_now() -> Result<Option<DriverNow>, ()> {
    unsafe extern "C" {
        // asio.cpp (ASIO SDK, compiled into asio-sys, whose own bindings of it are private)
        fn ASIOGetSampleRate(rate: *mut f64) -> i32;
        fn ASIOGetBufferSize(min: *mut i32, max: *mut i32, pref: *mut i32, gran: *mut i32) -> i32;
    }
    crate::host_thread::run(std::time::Duration::from_secs(1), |_| {
        let mut rate = 0f64;
        let (mut min, mut max, mut pref, mut gran) = (0i32, 0i32, 0i32, 0i32);
        // SAFETY: plain queries to the loaded driver, on the thread that owns it; all
        // pointers are to locals that outlive the calls.
        let ok = unsafe {
            ASIOGetSampleRate(&mut rate) == 0
                && ASIOGetBufferSize(&mut min, &mut max, &mut pref, &mut gran) == 0
        };
        // the latency can change without the buffer (a "safe mode" in the panel), and some
        // drivers report more right after starting than once settled: read it every time
        ok.then(|| DriverNow {
            rate: rate.round() as u32,
            pref: pref.max(0) as u32,
            latency: asio_latencies(),
        })
    })
    .ok_or(())
}

#[cfg(not(all(windows, feature = "asio")))]
pub(crate) fn asio_driver_now() -> Result<Option<DriverNow>, ()> {
    Ok(None)
}

/// A device's name: for ASIO the driver's, which is what the settings keep and what cpal
/// called `name()` up to 0.17.
pub(crate) fn name_of(d: &cpal::Device) -> Option<String> {
    d.description().ok().map(|x| x.name().to_string())
}

fn input_channels(d: &cpal::Device) -> u16 {
    let max = d
        .supported_input_configs()
        .ok()
        .and_then(|it| it.map(|c| c.channels()).max())
        .unwrap_or(0);
    max.max(d.default_input_config().map(|c| c.channels()).unwrap_or(0))
}

fn output_channels(d: &cpal::Device) -> u16 {
    let max = d
        .supported_output_configs()
        .ok()
        .and_then(|it| it.map(|c| c.channels()).max())
        .unwrap_or(0);
    max.max(d.default_output_config().map(|c| c.channels()).unwrap_or(0))
}

pub(crate) fn find_device(
    host: &cpal::Host,
    name: Option<&str>,
    input: bool,
) -> Option<cpal::Device> {
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        let found = if input {
            host.input_devices()
        } else {
            host.output_devices()
        }
        .ok()
        .and_then(|mut it| it.find(|d| name_of(d).as_deref() == Some(name)));
        if found.is_some() {
            return found;
        }
        tracing::warn!(
            "device {name:?} not found for {}, using default",
            if input { "input" } else { "output" }
        );
    }
    if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    }
}

/// Which of the two drivers found serves both directions (see [`one_driver`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OneDriver {
    /// the one the input was found on (nearly always: the output was found on it too)
    Input,
    /// the one the output was found on
    Output,
}

/// The one driver to open. One ASIO driver serves both directions and only one can be
/// loaded at a time, but each direction is looked for by itself, falling back to the first
/// driver that has it (see [`find_device`]): `input` is the driver the input was found on
/// and whether it has outputs too, `output` the one the output was found on and whether it
/// has inputs too; `named` is the driver the settings name, if any.
///
/// With a driver of one direction only (a DAC's: outputs alone) listed before the
/// interface, "the first driver" was the interface for the input and the DAC for the
/// output: two drivers, and nothing opened until a device was chosen by name. It is the
/// first one that has both. Chosen by name, a one-way driver borrowed the direction it
/// lacks from another in the same way, and failed with whatever the second driver's
/// loading said: now it says what is missing.
pub(crate) fn one_driver(
    named: Option<&str>,
    input: Option<(&str, bool)>,
    output: Option<(&str, bool)>,
) -> Result<OneDriver, crate::EngineError> {
    use crate::EngineError::{NoDevice, NoInputs, NoOutputs};
    let named = named.filter(|n| !n.is_empty());
    match (input, output) {
        (None, None) => Err(NoDevice("input")),
        (None, Some(_)) => Err(NoInputs),
        (Some(_), None) => Err(NoOutputs),
        (Some((i, _)), Some((o, _))) if i == o => Ok(OneDriver::Input),
        // the one named is there, with one direction only
        (Some(_), Some((o, _))) if named == Some(o) => Err(NoInputs),
        (Some((i, _)), Some(_)) if named == Some(i) => Err(NoOutputs),
        // none named, or the one named is not there: the first that has both
        (Some((_, true)), Some(_)) => Ok(OneDriver::Input),
        (Some(_), Some((_, true))) => Ok(OneDriver::Output),
        (Some(_), Some(_)) => Err(NoOutputs),
    }
}

/// The system's own code page (`CP_ACP`): what a driver writes its names in.
#[cfg(all(windows, feature = "asio"))]
const CP_SYSTEM: u32 = 0;

/// A name as an ASIO driver gives it: bytes in Windows' code page for programs that do not
/// speak Unicode (949 on a Korean system, 932 on a Japanese one), not UTF-8. Read as UTF-8,
/// a Korean or Japanese channel name came out as question marks. Plain ASCII (nearly every
/// driver) and names that are UTF-8 after all stay as they are.
#[cfg(windows)]
#[cfg_attr(not(feature = "asio"), allow(dead_code))]
fn driver_text(bytes: &[u8], code_page: u32) -> String {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let mut wide = vec![0u16; bytes.len()];
    // SAFETY: both buffers are ours, with the lengths given; a character never takes more
    // UTF-16 units than it took bytes
    let n = unsafe {
        MultiByteToWideChar(
            code_page,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            wide.as_mut_ptr(),
            wide.len() as i32,
        )
    };
    if n <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    String::from_utf16_lossy(&wide[..n as usize])
}

#[cfg(all(test, windows))]
mod name_tests {
    use super::driver_text;

    #[test]
    fn a_drivers_names_are_read_in_its_code_page() {
        assert_eq!(driver_text(b"Analogue 1", 0), "Analogue 1");
        // "마이크 1" in code page 949 (Korean), "マイク 1" in 932 (Japanese)
        assert_eq!(
            driver_text(&[0xB8, 0xB6, 0xC0, 0xCC, 0xC5, 0xA9, b' ', b'1'], 949),
            "마이크 1"
        );
        assert_eq!(
            driver_text(&[0x83, 0x7D, 0x83, 0x43, 0x83, 0x4E, b' ', b'1'], 932),
            "マイク 1"
        );
        // a driver that writes UTF-8 after all
        assert_eq!(driver_text("마이크".as_bytes(), 949), "마이크");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// While an engine of ours has a driver open, a listing that found none is not given out
    /// again (there is the one open): asked anew once it has closed. One that found drivers
    /// is, as it was.
    #[test]
    fn a_listing_of_none_is_not_given_out_while_a_driver_is_open() {
        let driver = DeviceInfo {
            id: "Interface".into(),
            label: "Interface".into(),
            has_input: true,
            has_output: true,
            inputs: 2,
            input_names: Vec::new(),
            outputs: 2,
            output_names: Vec::new(),
        };
        assert!(while_open(&None).is_none(), "never listed");
        assert!(while_open(&Some((Vec::new(), 0))).is_none(), "listed none");
        let found = while_open(&Some((vec![driver], 2))).expect("listed one");
        assert_eq!((found.0.len(), found.1), (1, 2));
    }

    /// One driver for both directions: the one named when it has both, the first that has
    /// both when none is named (a DAC's driver, outputs alone, may come before the
    /// interface's), and a named one with one direction only is told as that, not opened
    /// together with another.
    #[test]
    fn one_driver_serves_both_directions() {
        use crate::EngineError::{NoDevice, NoInputs, NoOutputs};
        let pick = |named, i, o| one_driver(named, i, o).map_err(|e| e.to_string());
        let err = |e: crate::EngineError| Err(e.to_string());
        // the usual: the interface, named or the first
        let both = Some(("Interface", true));
        assert_eq!(pick(Some("Interface"), both, both), Ok(OneDriver::Input));
        assert_eq!(pick(None, both, both), Ok(OneDriver::Input));
        assert_eq!(pick(Some(""), both, both), Ok(OneDriver::Input));
        // a DAC's driver before the interface, none named: the interface for both
        let dac = Some(("DAC", false));
        assert_eq!(pick(None, both, dac), Ok(OneDriver::Input));
        assert_eq!(pick(Some(""), both, dac), Ok(OneDriver::Input));
        // (and one with inputs alone before it)
        let mic = Some(("Mic", false));
        assert_eq!(pick(None, mic, both), Ok(OneDriver::Output));
        // the one named is gone (unplugged, its driver removed): the first with both
        assert_eq!(pick(Some("Gone"), both, dac), Ok(OneDriver::Input));
        // the DAC by name: it has no inputs, and the interface's are not borrowed
        assert_eq!(pick(Some("DAC"), both, dac), err(NoInputs));
        assert_eq!(pick(Some("Mic"), mic, both), err(NoOutputs));
        // no driver with both, or with one direction, or none at all
        assert_eq!(pick(None, mic, dac), err(NoOutputs));
        assert_eq!(pick(None, None, dac), err(NoInputs));
        assert_eq!(pick(Some("DAC"), None, dac), err(NoInputs));
        assert_eq!(pick(None, mic, None), err(NoOutputs));
        assert_eq!(pick(None, None, None), err(NoDevice("input")));
    }

    /// The last listing is free while the drivers are asked (one that hangs there must not
    /// keep it: `default_input_channels` reads it from another thread), and holds what was
    /// found afterwards. With a driver open nothing is asked.
    #[test]
    fn the_last_listing_is_not_held_while_the_drivers_are_asked() {
        let last = std::sync::Mutex::new(None);
        let found = listing_now(&last, false, || {
            assert!(last.try_lock().is_ok(), "held while the drivers are asked");
            (Vec::new(), 2)
        });
        assert_eq!(found, Some((Vec::new(), 2)));
        assert_eq!(*last.lock().unwrap(), Some((Vec::new(), 2)));
        // (an engine has a driver open: the last listing, which found none, is not given)
        let asked = listing_now(&last, true, || unreachable!("no driver is asked"));
        assert_eq!(asked, None);
    }
}
