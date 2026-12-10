//! The audio side of the plugin (the component the host runs on its audio thread): the
//! block is handed to the app over the bridge and the room's mix comes back.

use super::*;

/* ───────────────────────── processor ───────────────────────── */

/// What only the audio thread touches (VST3 does not call `process` concurrently with
/// itself or with setup): preallocated buffers and the stream format.
pub(super) struct Audio {
    pub(super) sample_rate: u32,
    /// blocks in a row the app's answer did not come in time: then we stop waiting for it
    /// (the app is gone or stuck) until it answers in time again
    pub(super) missed: u32,
    /// the level your own sound went out at in the last block
    pub(super) own: f32,
    pub(super) up: Vec<f32>,
    pub(super) down: Vec<f32>,
}

pub(super) struct Processor {
    pub(super) bypass: AtomicBool,
    pub(super) own: AtomicBool,
    pub(super) link: Arc<Link>,
    pub(super) worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    pub(super) audio: Mutex<Audio>,
    pub(super) max_block: AtomicU32,
    /// the bus widths agreed with the host (2 = stereo, the default; 1 on a mono track)
    pub(super) in_channels: AtomicU32,
    pub(super) out_channels: AtomicU32,
}

impl Class for Processor {
    type Interfaces = (IComponent, IAudioProcessor, IProcessContextRequirements);
}

impl Processor {
    pub(super) const CID: TUID = uid(0x6A3C_1E52, 0x8F0B_4D7A, 0x9C21_5B7E, 0x0A61_C0DE);

    pub(super) fn new() -> Self {
        Self {
            bypass: AtomicBool::new(false),
            own: AtomicBool::new(true),
            link: Link::new(),
            worker: Mutex::new(None),
            audio: Mutex::new(Audio {
                sample_rate: 48_000,
                missed: 0,
                own: f32::NAN,
                up: Vec::new(),
                down: Vec::new(),
            }),
            max_block: AtomicU32::new(0),
            in_channels: AtomicU32::new(2),
            out_channels: AtomicU32::new(2),
        }
    }

    /// Starts looking for the app (when the DAW activates us).
    pub(super) fn connect(&self) {
        let mut w = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if w.is_none() {
            self.link.stop.store(false, Relaxed);
            let link = self.link.clone();
            let id = instance_id();
            *w = std::thread::Builder::new()
                .name("gachi-plugin-link".into())
                .spawn(move || link.run(id))
                .ok();
        }
    }

    /// Lets go of the bridge (deactivated or removed): another instance may take it.
    pub(super) fn disconnect(&self) {
        self.link.stop.store(true, Relaxed);
        // (taken out first: joining while holding the lock would keep a `connect` from
        // another host thread waiting for as long as the link takes to stop)
        let worker = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(t) = worker {
            t.thread().unpark();
            let _ = t.join();
        }
    }

    /// Applies the last value of each parameter change in this block.
    pub(super) unsafe fn read_params(&self, changes: *mut IParameterChanges) {
        let Some(changes) = ComRef::from_raw(changes) else {
            return;
        };
        for i in 0..changes.getParameterCount() {
            let Some(q) = ComRef::from_raw(changes.getParameterData(i)) else {
                continue;
            };
            let n = q.getPointCount();
            if n <= 0 {
                continue;
            }
            let (mut offset, mut value) = (0, 0.0);
            if q.getPoint(n - 1, &mut offset, &mut value) != kResultTrue {
                continue;
            }
            match q.getParameterId() {
                P_BYPASS => self.bypass.store(value >= 0.5, Relaxed),
                P_OWN => self.own.store(value >= 0.5, Relaxed),
                _ => {}
            }
        }
    }
}

/// Sends `a.up[..n * 2]` (the block, already copied in) and leaves the app's mix in
/// `a.down[..n * 2]` (silence for what did not come back in time).
#[cfg(windows)]
pub(super) fn exchange(a: &mut Audio, end: &mut Bridge, n: usize) {
    // every block, not only on a change: the bridge may be a new one (the app restarted
    // and started on a fresh region) that has never heard it. Two stores into the line
    // the heartbeat already writes.
    end.set_format(a.sample_rate, n as u32);
    // what is waiting already was mixed for an earlier block (the app answered late once):
    // this block's mix comes after it. Waiting only for "a block's worth" took that old
    // mix for this one, and from then on every block played the mix of the block before:
    // a block of delay for good, from a single late answer
    let stale = end.down_available();
    let want = stale + n;
    // 1. send (before anything of the others is added: it never goes back to them)
    let t = Instant::now();
    end.write_up(&a.up[..n * 2]);
    // 2. the app answers within microseconds: wait for it, a little. An app that keeps
    // missing (gone, stuck, or slower than the wait) is not waited for on every block (the
    // wait is a quarter of the block, spent on the DAW's audio thread), but on every 8th:
    // after a stall of a few blocks it is quick again, and back in step within 8 blocks
    let wait = a.missed < 2 || a.missed.is_multiple_of(8);
    let budget = if wait {
        Duration::from_secs_f64(n as f64 / a.sample_rate.max(1) as f64 / 4.0).min(MAX_WAIT)
    } else {
        Duration::ZERO
    };
    while end.down_available() < want && t.elapsed() < budget && end.app_alive() {
        std::hint::spin_loop();
    }
    a.missed = if end.down_available() >= want {
        0
    } else {
        a.missed.saturating_add(1)
    };
    // 3. the newest block's worth: what is older goes (play current sound, not old). If
    // this block's mix is not back, that is the last one's: a block late beats silence
    let mut extra = end.down_available().saturating_sub(n);
    while extra > 0 {
        let k = extra.min(n);
        if end.read_down(&mut a.down[..k * 2]) == 0 {
            break;
        }
        extra -= k;
    }
    let got = end.read_down(&mut a.down[..n * 2]);
    a.down[got * 2..n * 2].fill(0.0);
    // what came back goes into the DAW's mix: nothing that is not a number (one would
    // spoil the DAW's mix bus until it is restarted), nothing far over full scale. The
    // app's mix is limited and never is either; the shared region is anyone's on this
    // desktop to write
    for x in &mut a.down[..got * 2] {
        *x = if x.is_finite() {
            x.clamp(-4.0, 4.0)
        } else {
            0.0
        };
    }
}

#[cfg(not(windows))]
pub(super) fn exchange(a: &mut Audio, _: &mut Bridge, n: usize) {
    a.down[..n * 2].fill(0.0);
}

#[cfg(windows)]
pub(super) fn own_gain(end: &Bridge) -> f32 {
    end.own_gain()
}

#[cfg(not(windows))]
pub(super) fn own_gain(_: &Bridge) -> f32 {
    1.0
}

/// Still ours and the app is there: the background thread need not look.
#[cfg(windows)]
pub(super) fn bridge_well(end: &Bridge) -> bool {
    end.owns() && end.app_alive()
}

#[cfg(not(windows))]
pub(super) fn bridge_well(_: &Bridge) -> bool {
    false
}

/// One block's buffers as the host handed them over. Raw pointers only: the host may
/// process in place (input and output the same memory), so no input slice may live while
/// the output is written.
struct Block {
    /// frames in the block
    n: usize,
    /// channels in and out (1 or 2)
    ic: usize,
    oc: usize,
    /// the input's left and right (the same one for a mono input)
    li: *const f32,
    ri: *const f32,
    /// the output's left, and its right if it has one
    lo: *mut f32,
    ro: Option<*mut f32>,
    in_silent: u64,
    out_bus: *mut AudioBusBuffers,
}

impl Block {
    /// The buffers of this block, if there is anything to do with them (`None`: no frames,
    /// no bus, no channel, or a pointer the host left null).
    unsafe fn of(data: &ProcessData) -> Option<Self> {
        let n = data.numSamples.max(0) as usize;
        if n == 0
            || data.numInputs < 1
            || data.numOutputs < 1
            || data.inputs.is_null()
            || data.outputs.is_null()
        {
            return None;
        }
        let ins = &*data.inputs;
        let outs = &*data.outputs;
        // a mono track hands over one channel (whatever arrangement was agreed): take what
        // is there. Leaving the output unwritten would play whatever was in the buffer.
        let (ic, oc) = (
            ins.numChannels.clamp(0, 2) as usize,
            outs.numChannels.clamp(0, 2) as usize,
        );
        if ic == 0
            || oc == 0
            || ins.__field0.channelBuffers32.is_null()
            || outs.__field0.channelBuffers32.is_null()
        {
            return None;
        }
        let in_ch = slice::from_raw_parts(ins.__field0.channelBuffers32, ic);
        let out_ch = slice::from_raw_parts(outs.__field0.channelBuffers32, oc);
        if in_ch.iter().chain(out_ch).any(|p| p.is_null()) {
            return None;
        }
        Some(Self {
            n,
            ic,
            oc,
            li: in_ch[0] as *const f32,
            ri: in_ch[ic - 1] as *const f32,
            lo: out_ch[0],
            ro: (oc == 2).then(|| out_ch[1]),
            in_silent: ins.silenceFlags,
            out_bus: data.outputs,
        })
    }

    /// The input to the output as it is (a mono output gets both sides, halved).
    unsafe fn pass(&self) {
        let (n, li, ri, lo) = (self.n, self.li, self.ri, self.lo);
        match self.ro {
            Some(ro) => {
                // (the right first: with a mono input processed in place, writing the
                // left would not change what the right is copied from, either way)
                ptr::copy(ri, ro, n);
                ptr::copy(li, lo, n);
            }
            None if self.ic == 2 => {
                for k in 0..n {
                    *lo.add(k) = (*li.add(k) + *ri.add(k)) * 0.5;
                }
            }
            None => ptr::copy(li, lo, n),
        }
        // (one flag bit per channel)
        (*self.out_bus).silenceFlags = if self.in_silent != 0 {
            (1u64 << self.oc) - 1
        } else {
            0
        };
    }

    /// The input into `up` (interleaved stereo): what goes to the app.
    unsafe fn read_into(&self, up: &mut [f32]) {
        for k in 0..self.n {
            up[k * 2] = *self.li.add(k);
            up[k * 2 + 1] = *self.ri.add(k);
        }
    }

    /// The output: your own sound (`up`) at a level that moves from `from` to `own` over
    /// the block, and the others' (`down`) on top.
    unsafe fn write_mix(&self, up: &[f32], down: &[f32], from: f32, own: f32) {
        let (n, lo) = (self.n, self.lo);
        let step = (own - from) / n as f32;
        match self.ro {
            Some(ro) => {
                for k in 0..n {
                    let g = from + step * (k + 1) as f32;
                    *lo.add(k) = up[k * 2] * g + down[k * 2];
                    *ro.add(k) = up[k * 2 + 1] * g + down[k * 2 + 1];
                }
            }
            // a mono output: both sides of your sound and of the others, halved
            None => {
                for k in 0..n {
                    let g = from + step * (k + 1) as f32;
                    *lo.add(k) =
                        ((up[k * 2] + up[k * 2 + 1]) * g + down[k * 2] + down[k * 2 + 1]) * 0.5;
                }
            }
        }
        // the others' sound is in it even when the input was silent: a host that skips
        // silent buffers further down must not skip this one
        (*self.out_bus).silenceFlags = 0;
    }
}

impl Processor {
    /// One block (see the module docs). Called through `process`, which keeps a panic in.
    pub(super) unsafe fn process_block(&self, data: *mut ProcessData) -> tresult {
        let Some(data) = data.as_ref() else {
            return kInvalidArgument;
        };
        // 32-bit float only (canProcessSampleSize); a host that sends 64-bit anyway would
        // have us read its doubles as floats
        if data.symbolicSampleSize != SymbolicSampleSizes_::kSample32 {
            return kResultFalse;
        }
        self.read_params(data.inputParameterChanges);
        let Some(block) = Block::of(data) else {
            return kResultOk;
        };
        let n = block.n;
        // a render to a file runs faster than time: nothing to send to the room, and
        // nothing of the room to print into the file
        if data.processMode == ProcessModes_::kOffline {
            block.pass();
            return kResultOk;
        }
        let Ok(mut a) = self.audio.try_lock() else {
            block.pass();
            return kResultOk;
        };
        if self.bypass.load(Relaxed) || a.up.len() < n * 2 {
            a.own = 1.0;
            block.pass();
            return kResultOk;
        }
        // the bridge is being (re)opened right now, or there is no app: pass through
        // (at full level: when the app is back, the level moves from there)
        let Ok(mut guard) = self.link.end.try_lock() else {
            a.own = 1.0;
            block.pass();
            return kResultOk;
        };
        let Some(end) = guard.as_mut() else {
            a.own = 1.0;
            block.pass();
            return kResultOk;
        };
        block.read_into(&mut a.up);
        exchange(&mut a, end, n);
        let own = if self.own.load(Relaxed) {
            own_gain(end)
        } else {
            0.0
        };
        self.link.well.store(bridge_well(end), Relaxed);
        self.link.blocks.fetch_add(1, Relaxed);
        drop(guard);
        // (the level moves there over the block: a jump would click)
        let from = if a.own.is_nan() { own } else { a.own };
        a.own = own;
        block.write_mix(&a.up, &a.down, from, own);
        kResultOk
    }
}

impl Drop for Processor {
    fn drop(&mut self) {
        self.disconnect();
    }
}

impl IPluginBaseTrait for Processor {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        self.disconnect();
        kResultOk
    }
}

/// The main bus, either way.
pub(super) unsafe fn main_bus(dir: BusDirection, bus: *mut BusInfo, channels: i32) {
    let bus = &mut *bus;
    bus.mediaType = MediaTypes_::kAudio as MediaType;
    bus.direction = dir;
    bus.channelCount = channels;
    copy_wstring(
        if dir == BusDirections_::kInput as BusDirection {
            "Input"
        } else {
            "Output"
        },
        &mut bus.name,
    );
    bus.busType = BusTypes_::kMain as BusType;
    bus.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
}

/// Saved state: [bypass, my sound], one byte each.
pub(super) unsafe fn write_state(stream: *mut IBStream, bypass: bool, own: bool) -> tresult {
    let Some(s) = ComRef::from_raw(stream) else {
        return kResultFalse;
    };
    let mut bytes = [bypass as u8, own as u8];
    let mut written = 0;
    s.write(bytes.as_mut_ptr() as *mut c_void, 2, &mut written)
}

pub(super) unsafe fn read_state(stream: *mut IBStream) -> Option<(bool, bool)> {
    let s = ComRef::from_raw(stream)?;
    let mut bytes = [0u8, 1u8];
    let mut read = 0;
    (s.read(bytes.as_mut_ptr() as *mut c_void, 2, &mut read) == kResultOk && read == 2)
        .then_some((bytes[0] != 0, bytes[1] != 0))
}

impl IComponentTrait for Processor {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        if class_id.is_null() {
            return kInvalidArgument;
        }
        *class_id = Controller::CID;
        kResultOk
    }

    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }

    unsafe fn getBusCount(&self, media: MediaType, _dir: BusDirection) -> i32 {
        (media == MediaTypes_::kAudio as MediaType) as i32
    }

    unsafe fn getBusInfo(
        &self,
        media: MediaType,
        dir: BusDirection,
        index: i32,
        bus: *mut BusInfo,
    ) -> tresult {
        if media != MediaTypes_::kAudio as MediaType || index != 0 || bus.is_null() {
            return kInvalidArgument;
        }
        let input = dir == BusDirections_::kInput as BusDirection;
        main_bus(
            dir,
            bus,
            if input {
                &self.in_channels
            } else {
                &self.out_channels
            }
            .load(Relaxed) as i32,
        );
        kResultOk
    }

    unsafe fn getRoutingInfo(
        &self,
        _in_info: *mut RoutingInfo,
        _out_info: *mut RoutingInfo,
    ) -> tresult {
        kNotImplemented
    }

    unsafe fn activateBus(
        &self,
        _media: MediaType,
        _dir: BusDirection,
        _index: i32,
        _state: TBool,
    ) -> tresult {
        kResultOk
    }

    unsafe fn setActive(&self, state: TBool) -> tresult {
        if state != 0 {
            self.connect();
        } else {
            self.disconnect();
        }
        kResultOk
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        if let Some((bypass, own)) = read_state(state) {
            self.bypass.store(bypass, Relaxed);
            self.own.store(own, Relaxed);
        }
        kResultOk
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        write_state(state, self.bypass.load(Relaxed), self.own.load(Relaxed))
    }
}

impl IAudioProcessorTrait for Processor {
    unsafe fn setBusArrangements(
        &self,
        inputs: *mut SpeakerArrangement,
        num_ins: i32,
        outputs: *mut SpeakerArrangement,
        num_outs: i32,
    ) -> tresult {
        if num_ins != 1 || num_outs != 1 || inputs.is_null() || outputs.is_null() {
            return kResultFalse;
        }
        // stereo, or mono in (a mono track: a microphone, a guitar) with a mono or stereo
        // output. Some hosts refuse to insert a stereo-only plugin on a mono track.
        let width = |a: SpeakerArrangement| match a {
            SpeakerArr::kStereo => Some(2),
            SpeakerArr::kMono => Some(1),
            _ => None,
        };
        match (width(*inputs), width(*outputs)) {
            (Some(i), Some(o)) if i <= o => {
                self.in_channels.store(i, Relaxed);
                self.out_channels.store(o, Relaxed);
                kResultTrue
            }
            _ => kResultFalse,
        }
    }

    unsafe fn getBusArrangement(
        &self,
        dir: BusDirection,
        index: i32,
        arr: *mut SpeakerArrangement,
    ) -> tresult {
        if index != 0 || arr.is_null() {
            return kInvalidArgument;
        }
        let input = dir == BusDirections_::kInput as BusDirection;
        let channels = if input {
            &self.in_channels
        } else {
            &self.out_channels
        }
        .load(Relaxed);
        *arr = if channels == 1 {
            SpeakerArr::kMono
        } else {
            SpeakerArr::kStereo
        };
        kResultOk
    }

    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 {
            kResultOk
        } else {
            kNotImplemented
        }
    }

    unsafe fn getLatencySamples(&self) -> u32 {
        0 // the mix comes back within the block: nothing for the DAW to compensate
    }

    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        let Some(setup) = setup.as_ref() else {
            return kInvalidArgument;
        };
        let max = setup.maxSamplesPerBlock.max(1) as usize;
        self.max_block.store(max as u32, Relaxed);
        // buffers are sized here, never on the audio thread
        let mut a = self.audio.lock().unwrap_or_else(|e| e.into_inner());
        a.sample_rate = setup.sampleRate.round() as u32;
        a.up = vec![0.0; max * 2];
        a.down = vec![0.0; max * 2];
        kResultOk
    }

    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }

    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        // a panic must not unwind into the host (it would take the DAW down with it): the
        // block is then left as the host gave it
        // SAFETY: `data` is the host's for this call, as `process` was given it;
        // `process_block` checks every pointer in it before it reads through one.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            self.process_block(data)
        }))
        .unwrap_or(kResultFalse)
    }

    unsafe fn getTailSamples(&self) -> u32 {
        INFINITE_TAIL
    }
}

impl IProcessContextRequirementsTrait for Processor {
    unsafe fn getProcessContextRequirements(&self) -> u32 {
        0
    }
}
