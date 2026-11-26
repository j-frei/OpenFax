//! Narrow FFI bindings to the public SpanDSP 0.0.6 headers.
//! All state is opaque and its allocation is managed by SpanDSP.

use super::{t30, udptl, ResolutionFallbacks};
use crate::document::Resolution;
use std::cell::Cell;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io;
use std::path::Path;
use std::ptr::{self, NonNull};

type State = *mut c_void;
type PhaseE = unsafe extern "C" fn(State, State, c_int);
type PhaseB = unsafe extern "C" fn(State, State, c_int) -> c_int;
type FrameHandler = unsafe extern "C" fn(State, State, c_int, *const u8, c_int);
type SetTxFile = unsafe extern "C" fn(State, *const c_char, c_int, c_int);
type Packet = unsafe extern "C" fn(State, State, *const u8, c_int, c_int) -> c_int;

macro_rules! symbols {
    ($($name:ident($($arg:ident : $ty:ty),*) $(-> $result:ty)?),+ $(,)?) => {
        pub(crate) struct Library {
            $($name: unsafe extern "C" fn($($ty),*) $(-> $result)?,)+
            _library: Option<libloading::Library>,
        }

        #[cfg(feature = "static-spandsp")]
        mod linked {
            use super::*;
            extern "C" {
                $(pub(super) fn $name($($arg: $ty),*) $(-> $result)?;)+
            }
        }

        impl Library {
            pub(crate) unsafe fn load(path: &Path) -> io::Result<Self> {
                // SAFETY: the caller guarantees this is a trusted 0.0.6 ABI library.
                let library = unsafe { libloading::Library::new(path) }.map_err(io::Error::other)?;
                Ok(Self {
                    $($name: *unsafe { library.get::<unsafe extern "C" fn($($ty),*) $(-> $result)?>(concat!(stringify!($name), "\0").as_bytes()) }
                        .map_err(io::Error::other)?,)+
                    _library: Some(library),
                })
            }

            #[cfg(feature = "static-spandsp")]
            pub(crate) fn linked() -> Self {
                Self {
                    $($name: linked::$name,)+
                    _library: None,
                }
            }
        }
    };
}

#[repr(C)]
#[derive(Default)]
struct TransferStats {
    bit_rate: c_int,
    error_correcting_mode: c_int,
    pages_tx: c_int,
    pages_rx: c_int,
    pages_in_file: c_int,
    x_resolution: c_int,
    y_resolution: c_int,
    width: c_int,
    length: c_int,
    image_size: c_int,
    encoding: c_int,
    bad_rows: c_int,
    longest_bad_row_run: c_int,
    error_correcting_mode_retries: c_int,
    current_status: c_int,
}

symbols! {
    fax_init(state: State, second: c_int) -> State,
    fax_free(state: State) -> c_int,
    fax_get_t30_state(state: State) -> State,
    fax_set_transmit_on_idle(state: State, second: c_int),
    fax_rx_fillin(state: State, second: c_int) -> c_int,
    fax_rx(state: State, second: *mut i16, third: c_int) -> c_int,
    fax_tx(state: State, second: *mut i16, third: c_int) -> c_int,
    g711_init(state: State, second: c_int) -> State,
    g711_free(state: State) -> c_int,
    g711_encode(state: State, second: *mut u8, third: *const i16, fourth: c_int) -> c_int,
    g711_decode(state: State, second: *mut i16, third: *const u8, fourth: c_int) -> c_int,
    t30_get_rx_ident(state: State) -> *const c_char,
    t30_completion_code_to_str(state: c_int) -> *const c_char,
    t30_get_transfer_statistics(state: State, second: *mut TransferStats),
    t30_set_phase_e_handler(state: State, second: PhaseE, third: State),
    t30_set_phase_b_handler(state: State, second: PhaseB, third: State),
    t30_set_real_time_frame_handler(state: State, second: FrameHandler, third: State),
    t30_set_ecm_capability(state: State, second: c_int) -> c_int,
    t30_set_supported_compressions(state: State, second: c_int) -> c_int,
    t30_set_supported_resolutions(state: State, second: c_int) -> c_int,
    t30_terminate(state: State),
    t30_set_tx_file(state: State, second: *const c_char, third: c_int, fourth: c_int),
    t30_set_rx_file(state: State, second: *const c_char, third: c_int),
    t38_terminal_init(state: State, second: c_int, third: Packet, fourth: State) -> State,
    t38_terminal_free(state: State) -> c_int,
    t38_terminal_get_t30_state(state: State) -> State,
    t38_terminal_get_t38_core_state(state: State) -> State,
    t38_terminal_send_timeout(state: State, second: c_int) -> c_int,
    t38_set_max_datagram_size(state: State, second: c_int),
    t38_set_t38_version(state: State, second: c_int),
    t38_core_rx_ifp_packet(state: State, second: *const u8, third: c_int, fourth: u16) -> c_int,
}

struct Context<'a> {
    state: NonNull<c_void>,
    free: unsafe extern "C" fn(State) -> c_int,
    library: &'a Library,
}

impl<'a> Context<'a> {
    fn new(
        library: &'a Library,
        state: State,
        free: unsafe extern "C" fn(State) -> c_int,
    ) -> io::Result<Self> {
        let state = NonNull::new(state)
            .ok_or_else(|| io::Error::other("SpanDSP could not allocate a context"))?;
        Ok(Self {
            library,
            state,
            free,
        })
    }

    fn as_ptr(&self) -> State {
        self.state.as_ptr()
    }
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        // SAFETY: state is owned by this context and free matches its initializer.
        unsafe { (self.free)(self.as_ptr()) };
    }
}

struct Completion {
    t30: NonNull<c_void>,
    code: Box<Cell<Option<c_int>>>,
    _path: CString,
    raster: Box<RasterSession>,
}

#[derive(Default)]
struct RasterSession {
    monitor: t30::Monitor,
    fallback: Option<FallbackTiffs>,
}

struct FallbackTiffs {
    primary: Resolution,
    alternatives: Vec<(Resolution, CString)>,
    set_tx_file: SetTxFile,
    chosen: Cell<bool>,
}

impl Completion {
    fn new(library: &Library, t30: State, path: &Path, sender: bool) -> io::Result<Self> {
        let state = NonNull::new(t30)
            .ok_or_else(|| io::Error::other("SpanDSP supplied no T.30 context"))?;
        let path = CString::new(path.as_os_str().as_encoded_bytes()).map_err(io::Error::other)?;
        let mut code = Box::new(Cell::new(None::<c_int>));
        let mut raster = Box::<RasterSession>::default();
        // Public T30_SUPPORT_*_RESOLUTION constants from SpanDSP 0.0.6 t30.h.
        const RESOLUTIONS: c_int = 0x07 | 0x20000 | 0x40000 | (0x7f << 20);
        const T4_AND_T6: c_int = 0x02 | 0x04 | 0x08; // MH, MR, and MMR in t30.h.
                                                     // SAFETY: T.30 context, filename, and callback storage outlive the C calls.
        unsafe {
            if (library.t30_set_ecm_capability)(t30, 1) != 0
                || (library.t30_set_supported_compressions)(t30, T4_AND_T6) != 0
                || (library.t30_set_supported_resolutions)(t30, RESOLUTIONS) != 0
            {
                return Err(io::Error::other(
                    "could not configure SpanDSP T.30 capabilities",
                ));
            }
            (library.t30_set_phase_e_handler)(t30, phase_e, ptr::from_mut(code.as_mut()).cast());
            if sender {
                (library.t30_set_real_time_frame_handler)(
                    t30,
                    observe_frame,
                    ptr::from_mut(raster.as_mut()).cast(),
                );
                (library.t30_set_tx_file)(t30, path.as_ptr(), -1, -1);
            } else {
                (library.t30_set_rx_file)(t30, path.as_ptr(), -1);
            }
        }
        Ok(Self {
            t30: state,
            code,
            _path: path,
            raster,
        })
    }

    fn completion_details(&self, library: &Library) -> (Option<String>, Option<String>) {
        // SAFETY: this live T.30 context and both API getters have the pinned
        // ABI. Non-null return values are NUL-terminated and copied immediately.
        let as_string = |ptr: *const c_char| unsafe {
            (!ptr.is_null()).then(|| CStr::from_ptr(ptr).to_string_lossy().into_owned())
        };
        unsafe {
            let status = self
                .code
                .get()
                .and_then(|code| as_string((library.t30_completion_code_to_str)(code)));
            let id = as_string((library.t30_get_rx_ident)(self.t30.as_ptr()))
                .filter(|s| !s.trim().is_empty());
            (status, id)
        }
    }

    fn status(&self, library: &Library) -> super::T30Status {
        // Before phase E we can still retain the observed counter, e.g. after remote BYE.
        let mut stats = TransferStats::default();
        // SAFETY: the ABI is pinned to 0.0.6 and the state is owned by the live endpoint.
        unsafe { (library.t30_get_transfer_statistics)(self.t30.as_ptr(), &mut stats) };
        // Avoid copying the final status strings during page transfer.
        let (completion_message, remote_station_id) = if self.code.get().is_some() {
            self.completion_details(library)
        } else {
            (None, None)
        };
        super::T30Status {
            completion_message,
            remote_station_id,
            completion_code: self.code.get(),
            pages_sent: u16::try_from(stats.pages_tx).ok(),
            bit_rate: u32::try_from(stats.bit_rate).ok().filter(|rate| *rate > 0),
            ecm: stats.error_correcting_mode != 0,
            ecm_retries: u32::try_from(stats.error_correcting_mode_retries).ok(),
            raster: self.raster.monitor.evidence.get(),
        }
    }

    fn enable_resolution_fallbacks(
        &mut self,
        library: &Library,
        fallbacks: &ResolutionFallbacks,
    ) -> io::Result<()> {
        let alternatives = fallbacks
            .alternatives
            .iter()
            .map(|(resolution, path)| {
                CString::new(path.as_os_str().as_encoded_bytes()).map(|path| (*resolution, path))
            })
            .collect::<Result<_, _>>()
            .map_err(io::Error::other)?;
        self.raster.fallback = Some(FallbackTiffs {
            primary: fallbacks.primary,
            alternatives,
            set_tx_file: library.t30_set_tx_file,
            chosen: Cell::new(false),
        });
        // SAFETY: the synchronous callback retains a pointer to the live boxed state.
        unsafe {
            (library.t30_set_phase_b_handler)(
                self.t30.as_ptr(),
                choose_tx_file,
                ptr::from_mut(self.raster.as_mut()).cast(),
            );
        }
        Ok(())
    }

    fn finish(&mut self, library: &Library) {
        // SAFETY: this endpoint owns the live T.30 state and callback storage.
        unsafe { (library.t30_terminate)(self.t30.as_ptr()) };
    }

    #[cfg(test)]
    fn disable_receiver_ecm(&self, library: &Library) {
        // SAFETY: the test endpoint owns the live T.30 state.
        unsafe { assert_eq!((library.t30_set_ecm_capability)(self.t30.as_ptr(), 0), 0) };
    }

    #[cfg(test)]
    fn limit_receiver_resolution(&self, library: &Library, allow_fine: bool) {
        const STANDARD: c_int = 0x01; // T30_SUPPORT_STANDARD_RESOLUTION in spandsp/t30.h.
        const FINE: c_int = 0x02; // T30_SUPPORT_FINE_RESOLUTION in spandsp/t30.h.
        let mask = STANDARD | if allow_fine { FINE } else { 0 };
        // SAFETY: the endpoint owns the live T.30 state.
        unsafe {
            assert_eq!(
                (library.t30_set_supported_resolutions)(self.t30.as_ptr(), mask),
                0
            );
        }
    }
}

unsafe extern "C" fn observe_frame(
    _: State,
    storage: State,
    incoming: c_int,
    msg: *const u8,
    len: c_int,
) {
    if msg.is_null() || !(3..=64).contains(&len) {
        return;
    }
    // SAFETY: SpanDSP lends this frame for the callback and the endpoint owns the boxed state.
    let raster = unsafe { &*storage.cast::<RasterSession>() };
    let frame = unsafe { std::slice::from_raw_parts(msg, len as usize) };
    raster.monitor.observe(incoming != 0, frame);
}

unsafe extern "C" fn choose_tx_file(state: State, storage: State, event: c_int) -> c_int {
    const T30_ERR_OK: c_int = 0;
    const T30_ERR_NORESSUPPORT: c_int = 11; // spandsp/t30.h, 0.0.6.
                                            // SAFETY: the endpoint owns the boxed state and invokes this callback synchronously.
    let session = unsafe { &*storage.cast::<RasterSession>() };
    let mut evidence = session.monitor.evidence.get();
    if let (Some(fallback), Some(receiver)) = (&session.fallback, evidence.receiver_dis) {
        if event == c_int::from(t30::DIS)
            && !fallback.chosen.replace(true)
            && !receiver.supports(fallback.primary)
        {
            if let Some((resolution, path)) = fallback
                .alternatives
                .iter()
                .find(|(r, _)| receiver.supports(*r))
            {
                // SpanDSP invokes phase B for DIS before it opens the transmit document.
                unsafe { (fallback.set_tx_file)(state, path.as_ptr(), -1, -1) };
                evidence.fallback_resolution = Some(*resolution);
                evidence.standard_fallback_selected = *resolution == Resolution::Standard;
                session.monitor.evidence.set(evidence);
            } else {
                evidence.unsupported_resolution = true;
                session.monitor.evidence.set(evidence);
                return T30_ERR_NORESSUPPORT;
            }
        }
    }
    T30_ERR_OK
}

unsafe extern "C" fn phase_e(_: State, storage: State, code: c_int) {
    // SAFETY: the wrapper passes a pointer to this endpoint's live completion cell.
    unsafe { &*storage.cast::<Cell<Option<c_int>>>() }.set(Some(code));
}

pub(super) struct AudioFax<'a> {
    context: Context<'a>,
    complete: Completion,
}

impl<'a> AudioFax<'a> {
    #[cfg(test)]
    pub(super) fn disable_receiver_ecm(&self) {
        self.complete.disable_receiver_ecm(self.context.library);
    }

    #[cfg(test)]
    pub(super) fn limit_receiver_resolution(&self, allow_fine: bool) {
        self.complete
            .limit_receiver_resolution(self.context.library, allow_fine);
    }

    pub(super) fn sender(library: &'a Library, path: &Path) -> io::Result<Self> {
        Self::new(library, path, true)
    }

    pub(super) fn receiver(library: &'a Library, path: &Path) -> io::Result<Self> {
        Self::new(library, path, false)
    }

    pub(super) fn enable_resolution_fallbacks(
        &mut self,
        fallbacks: &ResolutionFallbacks,
    ) -> io::Result<()> {
        self.complete
            .enable_resolution_fallbacks(self.context.library, fallbacks)
    }

    fn new(library: &'a Library, path: &Path, sender: bool) -> io::Result<Self> {
        // SAFETY: NULL asks SpanDSP to allocate an opaque context.
        let state = unsafe { (library.fax_init)(ptr::null_mut(), sender.into()) };
        let context = Context::new(library, state, library.fax_free)?;
        // SAFETY: the context is a live audio fax.
        let t30 = unsafe {
            (library.fax_set_transmit_on_idle)(state, 1);
            (library.fax_get_t30_state)(state)
        };
        Ok(Self {
            context,
            complete: Completion::new(library, t30, path, sender)?,
        })
    }

    pub(super) fn transmit(&mut self, samples: &mut [i16; super::FRAME_SAMPLES]) -> io::Result<()> {
        // SAFETY: the destination and length correspond to a full PCM frame.
        let count = unsafe {
            (self.context.library.fax_tx)(
                self.context.as_ptr(),
                samples.as_mut_ptr(),
                samples.len() as c_int,
            )
        };
        let count = usize::try_from(count)
            .ok()
            .filter(|count| *count <= samples.len())
            .ok_or_else(|| io::Error::other("invalid SpanDSP transmit sample count"))?;
        samples[count..].fill(0);
        Ok(())
    }

    pub(super) fn receive(&mut self, samples: &mut [i16; super::FRAME_SAMPLES]) -> io::Result<()> {
        // SAFETY: the writable PCM frame has the specified number of samples.
        let remaining = unsafe {
            (self.context.library.fax_rx)(
                self.context.as_ptr(),
                samples.as_mut_ptr(),
                samples.len() as c_int,
            )
        };
        if !(0..=samples.len() as c_int).contains(&remaining) {
            return Err(io::Error::other("invalid SpanDSP receive sample count"));
        }
        Ok(())
    }

    pub(super) fn missing_audio(&mut self) {
        // SAFETY: audio state is live. SpanDSP synthesizes the specified missing samples.
        unsafe {
            (self.context.library.fax_rx_fillin)(
                self.context.as_ptr(),
                super::FRAME_SAMPLES as c_int,
            )
        };
    }

    pub(super) fn status(&self) -> super::T30Status {
        self.complete.status(self.context.library)
    }

    pub(super) fn finish(&mut self) {
        self.complete.finish(self.context.library);
    }

    pub(super) fn result(&self) -> Option<c_int> {
        self.complete.code.get()
    }
}

pub(super) struct Codec<'a>(Context<'a>);

impl<'a> Codec<'a> {
    pub(super) fn alaw(library: &'a Library) -> io::Result<Self> {
        const ALAW: c_int = 0; // G711_ALAW in spandsp/g711.h.
                               // SAFETY: NULL requests allocation and the mode is declared by the library.
        let state = unsafe { (library.g711_init)(ptr::null_mut(), ALAW) };
        Ok(Self(Context::new(library, state, library.g711_free)?))
    }

    pub(super) fn encode(
        &mut self,
        input: &[i16; super::FRAME_SAMPLES],
    ) -> io::Result<[u8; super::FRAME_SAMPLES]> {
        let mut encoded = [0; super::FRAME_SAMPLES];
        let count = super::FRAME_SAMPLES as c_int;
        // SAFETY: source and destination have exactly count samples.
        let produced = unsafe {
            (self.0.library.g711_encode)(
                self.0.as_ptr(),
                encoded.as_mut_ptr(),
                input.as_ptr(),
                count,
            )
        };
        if produced != count {
            return Err(io::Error::other("SpanDSP returned a short G.711 frame"));
        }
        Ok(encoded)
    }

    pub(super) fn decode(
        &mut self,
        input: &[u8; super::FRAME_SAMPLES],
    ) -> io::Result<[i16; super::FRAME_SAMPLES]> {
        let mut pcm = [0; super::FRAME_SAMPLES];
        let count = super::FRAME_SAMPLES as c_int;
        // SAFETY: source and destination have exactly count samples.
        let produced = unsafe {
            (self.0.library.g711_decode)(self.0.as_ptr(), pcm.as_mut_ptr(), input.as_ptr(), count)
        };
        if produced != count {
            return Err(io::Error::other("SpanDSP returned a short G.711 frame"));
        }
        Ok(pcm)
    }
}

struct PacketQueue {
    next_sequence: u16,
    packets: Vec<(u16, Vec<u8>)>,
}

pub(super) struct PacketFax<'a> {
    context: Context<'a>,
    complete: Completion,
    core: NonNull<c_void>,
    queue: Box<PacketQueue>,
    transmitter: udptl::Sender,
    receiver: udptl::Receiver,
    tx_limit: usize,
}

impl<'a> PacketFax<'a> {
    #[cfg(test)]
    pub(super) fn disable_receiver_ecm(&self) {
        self.complete.disable_receiver_ecm(self.context.library);
    }

    #[cfg(test)]
    pub(super) fn limit_receiver_resolution(&self, allow_fine: bool) {
        self.complete
            .limit_receiver_resolution(self.context.library, allow_fine);
    }

    pub(super) fn sender(library: &'a Library, path: &Path) -> io::Result<Self> {
        Self::new(library, path, true)
    }

    pub(super) fn receiver(library: &'a Library, path: &Path) -> io::Result<Self> {
        Self::new(library, path, false)
    }

    pub(super) fn enable_resolution_fallbacks(
        &mut self,
        fallbacks: &ResolutionFallbacks,
    ) -> io::Result<()> {
        self.complete
            .enable_resolution_fallbacks(self.context.library, fallbacks)
    }

    fn new(library: &'a Library, path: &Path, sender: bool) -> io::Result<Self> {
        let mut queue = Box::new(PacketQueue {
            next_sequence: 0,
            packets: Vec::new(),
        });
        // SAFETY: the queue has a stable address and will outlive the terminal.
        let state = unsafe {
            (library.t38_terminal_init)(
                ptr::null_mut(),
                sender.into(),
                queue_packet,
                ptr::from_mut(queue.as_mut()).cast(),
            )
        };
        let context = Context::new(library, state, library.t38_terminal_free)?;
        // SAFETY: the terminal is live.
        let (t30, core) = unsafe {
            (
                (library.t38_terminal_get_t30_state)(state),
                (library.t38_terminal_get_t38_core_state)(state),
            )
        };
        let core = NonNull::new(core)
            .ok_or_else(|| io::Error::other("SpanDSP supplied no T.38 IFP context"))?;
        // SAFETY: core is borrowed from the terminal. Version zero is the baseline T.38 format.
        unsafe { (library.t38_set_t38_version)(core.as_ptr(), 0) };
        Ok(Self {
            context,
            complete: Completion::new(library, t30, path, sender)?,
            core,
            queue,
            transmitter: udptl::Sender::default(),
            receiver: udptl::Receiver::default(),
            tx_limit: 1200,
        })
    }

    pub(super) fn disable_redundancy(&mut self) {
        self.transmitter.disable_redundancy();
    }

    pub(super) fn set_datagram_limit(&mut self, limit: usize) {
        self.tx_limit = limit;
        // SAFETY: core is live. SDP validation bounds limit to a positive, small integer.
        unsafe {
            (self.context.library.t38_set_max_datagram_size)(self.core.as_ptr(), limit as c_int)
        };
    }

    pub(super) fn advance(
        &mut self,
        samples: usize,
        mut transmit: impl FnMut(u16, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let library = self.context.library;
        // SAFETY: the owning terminal is live and stores a pointer to self.queue.
        unsafe { (library.t38_terminal_send_timeout)(self.context.as_ptr(), samples as c_int) };
        for (sequence, ifp) in self.queue.packets.drain(..) {
            let datagram = self.transmitter.packet(sequence, &ifp, self.tx_limit)?;
            transmit(sequence, &datagram)?;
        }
        Ok(())
    }

    pub(super) fn receive(&mut self, datagram: &[u8]) -> io::Result<()> {
        if datagram.len() > 1200 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "UDPTL datagram exceeds receive limit",
            ));
        }
        for (sequence, ifp) in self.receiver.receive(datagram)? {
            // SAFETY: core is live and ifp is borrowed only for this call.
            let result = unsafe {
                (self.context.library.t38_core_rx_ifp_packet)(
                    self.core.as_ptr(),
                    ifp.as_ptr(),
                    ifp.len() as c_int,
                    sequence,
                )
            };
            if result < 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "SpanDSP rejected a T.38 IFP packet",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn status(&self) -> super::T30Status {
        self.complete.status(self.context.library)
    }

    pub(super) fn finish(&mut self) {
        self.complete.finish(self.context.library);
    }

    pub(super) fn result(&self) -> Option<c_int> {
        self.complete.code.get()
    }
}

unsafe extern "C" fn queue_packet(
    _: State,
    storage: State,
    data: *const u8,
    length: c_int,
    repeat: c_int,
) -> c_int {
    if repeat == 0 {
        return 0;
    }
    if data.is_null() || !(1..=16_384).contains(&length) {
        return -1;
    }
    // SAFETY: the queue is live and SpanDSP owns the input for the callback's duration.
    let queue = unsafe { &mut *storage.cast::<PacketQueue>() };
    let data = unsafe { std::slice::from_raw_parts(data, length as usize) };
    queue.packets.push((queue.next_sequence, data.to_vec()));
    queue.next_sequence = queue.next_sequence.wrapping_add(1);
    0
}
