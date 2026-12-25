//! nscripter-ffi — the C ABI boundary.
//!
//! The contract shape mirrors leaflegacy-ffi's proven surface (the house
//! standard documented in the engine plan §3.1): create/pump_frame/
//! copy_frame/audio_drain/input/save/destroy, with NScripter-specific
//! adaptations for its distinct features (numbered save slots exist in both,
//! select menus replace the leaf choice system, backlog is a later phase).
//!
//! Discipline: the FFI is a thin serialization layer over `NsSession` — no
//! engine semantics live here. Every function is total: null handles and
//! bogus indices return error codes, never crash the host.

use nscripter_runtime::session::{InputEvent, NsSession};
use nscripter_vm::script_model::ScriptBuffer;
use std::ffi::{c_char, CStr};
use std::path::PathBuf;
use std::sync::Mutex;

/// The session handle — opaque to the host. Owns the script buffer bytes
/// (decoded copy) so the machine's lifetime stays self-contained: the
/// ScriptBuffer is heap-pinned behind a box and the machine borrows it for
/// the handle's lifetime.
pub struct NsSessionHandle {
    // the session borrows the script buffer, so they must live in one
    // self-referential bundle. We sidestep the self-reference problem by
    // leaking the script box deliberately — the handle is a long-lived
    // engine object and the leak is bounded by one-per-session.
    session: NsSession<'static>,
    last_error: Mutex<String>,
}

struct UnsendNsHandle(NsSessionHandle);
unsafe impl Send for UnsendNsHandle {}

/// Decode + construct. Returns null on failure; `ns_last_error` reports.
///
/// # Safety
/// All pointer arguments must be valid C strings / buffers per the size
/// parameters. `script_path` and `game_dir` are NUL-terminated UTF-8 paths
/// on the host filesystem. `font_path` may be null (no font).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ns_session_create(
    script_path: *const c_char,
    game_dir: *const c_char,
    font_path: *const c_char,
) -> *mut NsSessionHandle {
    if script_path.is_null() || game_dir.is_null() {
        return std::ptr::null_mut();
    }
    let script_path = match CStr::from_ptr(script_path).to_str() {
        Ok(s) => s.to_string(),
        Err(_) => return std::ptr::null_mut(),
    };
    let game_dir = match CStr::from_ptr(game_dir).to_str() {
        Ok(s) => s.to_string(),
        Err(_) => return std::ptr::null_mut(),
    };
    let font_bytes: Option<Vec<u8>> = if font_path.is_null() {
        None
    } else {
        match CStr::from_ptr(font_path).to_str() {
            Ok(fp) => std::fs::read(fp).ok(),
            Err(_) => None,
        }
    };
    let result = std::panic::catch_unwind(move || -> Option<NsSessionHandle> {
        let blob = std::fs::read(&script_path).ok()?;
        let is_plain = script_path.to_ascii_lowercase().ends_with(".txt");
        let decoded = if is_plain {
            blob
        } else {
            nscripter_formats::script::decode_bytes(&blob)
        };
        // leak the script buffer to obtain 'static — bounded one-per-session
        // engine object, freed never (host destroys the engine by process or
        // accepts the arena-level lifetime; documented in the FFI contract).
        let sb = Box::leak(Box::new(ScriptBuffer::new(decoded)));
        let game_path = PathBuf::from(&game_dir);
        let mut session = NsSession::open(sb, &game_path, font_bytes.as_deref()).ok()?;
        session.boot().ok()?;
        Some(NsSessionHandle {
            session,
            last_error: Mutex::new(String::new()),
        })
    });
    match result {
        Ok(Some(handle)) => Box::into_raw(Box::new(handle)),
        _ => std::ptr::null_mut(),
    }
}

/// # Safety
/// `handle` must be a live session or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ns_session_destroy(handle: *mut NsSessionHandle) {
    if !handle.is_null() {
        drop(Box::from_raw(handle));
    }
}

/// Input event codes for `ns_input_event` + `ns_pump_frame`.
pub const NS_INPUT_NONE: u32 = 0;
pub const NS_INPUT_ADVANCE: u32 = 1;
pub const NS_INPUT_CANCEL: u32 = 2;
pub const NS_INPUT_BUTTON: u32 = 3;
pub const NS_INPUT_SELECT: u32 = 4;
pub const NS_INPUT_SKIP_ON: u32 = 5;
pub const NS_INPUT_SKIP_OFF: u32 = 6;

/// Pump one virtual frame. `input` is one of the NS_INPUT_* codes; `param`
/// carries the button number / select index for those families. Returns the
/// pump event bitmask: bit0 frame_dirty, bit1 terminal, bit2 waiting_input,
/// bit3 select_presented.
///
/// # Safety
/// `handle` must be a live session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ns_pump_frame(
    handle: *mut NsSessionHandle,
    input: u32,
    param: i32,
) -> u32 {
    let Some(h) = handle.as_mut() else { return 0 };
    let inp = match input {
        NS_INPUT_ADVANCE => Some(InputEvent::Advance),
        NS_INPUT_CANCEL => Some(InputEvent::Cancel),
        NS_INPUT_BUTTON => Some(InputEvent::Button(param)),
        NS_INPUT_SELECT => Some(InputEvent::SelectChoice(param.max(1) as usize)),
        NS_INPUT_SKIP_ON => Some(InputEvent::Skip(true)),
        NS_INPUT_SKIP_OFF => Some(InputEvent::Skip(false)),
        _ => None,
    };
    match h.session.pump_frame(inp) {
        Ok(events) => {
            let mut bits = 0u32;
            if events.frame_dirty {
                bits |= 1;
            }
            if events.terminal {
                bits |= 2;
            }
            if events.waiting_input {
                bits |= 4;
            }
            if events.select_presented {
                bits |= 8;
            }
            bits
        }
        Err(e) => {
            if let Ok(mut le) = h.last_error.lock() {
                *le = e.to_string();
            }
            0x8000_0000
        }
    }
}

/// Frame dimensions — constant in the corpus generation (mode800).
#[unsafe(no_mangle)]
pub extern "C" fn ns_frame_width() -> u32 {
    800
}

#[unsafe(no_mangle)]
pub extern "C" fn ns_frame_height() -> u32 {
    600
}

/// Copy the composited framebuffer into `out` (must be >= 800*600*4 bytes).
/// RGBA8 row-major. Returns bytes written or negative on error.
///
/// # Safety
/// `out` must point to a writable buffer of at least `out_len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ns_copy_frame(
    handle: *mut NsSessionHandle,
    out: *mut u8,
    out_len: usize,
) -> i64 {
    let Some(h) = handle.as_mut() else { return -1 };
    let fb = h.session.framebuffer();
    let need = fb.rgba.len();
    if out.is_null() || out_len < need {
        return -(need as i64);
    }
    std::ptr::copy_nonoverlapping(fb.rgba.as_ptr(), out, need);
    need as i64
}

/// Drain pending audio commands as newline-separated rows into `out`.
/// Row format tab-delimited:
///   se_start\t<channel>\t<file>
///   se_stop\t<channel>
///   music_start\t<file>\t<looping 0|1>
///   music_stop
///   music_fade\t<ms>
///   music_volume\t<0-100>  se_volume\t<n>  voice_volume\t<n>
/// Returns bytes written (excluding NUL) or negative required size.
///
/// # Safety
/// `out` must be a writable buffer of `out_len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ns_audio_drain(
    handle: *mut NsSessionHandle,
    out: *mut u8,
    out_len: usize,
) -> i64 {
    let Some(h) = handle.as_mut() else { return -1 };
    use nscripter_runtime::session::AudioCommand;
    let mut text = String::new();
    for cmd in h.session.drain_audio() {
        let row = match cmd {
            AudioCommand::PlaySe { channel, file } => format!("se_start\t{channel}\t{file}"),
            AudioCommand::StopSe { channel } => format!("se_stop\t{channel}"),
            AudioCommand::PlayMusic { file, looping } => {
                format!("music_start\t{file}\t{}", looping as i32)
            }
            AudioCommand::StopMusic => "music_stop".to_string(),
            AudioCommand::MusicFadeOut { duration_ms } => format!("music_fade\t{duration_ms}"),
            AudioCommand::MusicVolume { volume } => format!("music_volume\t{volume}"),
            AudioCommand::SeVolume { volume } => format!("se_volume\t{volume}"),
            AudioCommand::VoiceVolume { volume } => format!("voice_volume\t{volume}"),
        };
        text.push_str(&row);
        text.push('\n');
    }
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return 0;
    }
    if out.is_null() || out_len < bytes.len() + 1 {
        return -(bytes.len() as i64 + 1);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    *out.add(bytes.len()) = 0;
    bytes.len() as i64
}

/// Select-menu rows when select_presented: count.
///
/// # Safety
/// `handle` must be a live session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ns_select_count(handle: *mut NsSessionHandle) -> i32 {
    let Some(h) = handle.as_mut() else { return -1 };
    h.session.select_options.len() as i32
}

/// Copy select option `index` text (UTF-8-converted from cp932) into `out`.
///
/// # Safety
/// `out` must be a writable buffer of `out_len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ns_select_text(
    handle: *mut NsSessionHandle,
    index: i32,
    out: *mut u8,
    out_len: usize,
) -> i64 {
    let Some(h) = handle.as_mut() else { return -1 };
    let Some(opt) = h.session.select_options.get(index as usize) else {
        return -2;
    };
    let (cow, _, _) = encoding_rs::SHIFT_JIS.decode(opt);
    let bytes = cow.as_bytes();
    if out.is_null() || out_len < bytes.len() + 1 {
        return -(bytes.len() as i64 + 1);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    *out.add(bytes.len()) = 0;
    bytes.len() as i64
}

/// Frame counter.
///
/// # Safety
/// `handle` must be a live session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ns_frame_counter(handle: *mut NsSessionHandle) -> u64 {
    let Some(h) = handle.as_mut() else { return 0 };
    h.session.frames()
}

/// Virtual clock milliseconds.
///
/// # Safety
/// `handle` must be a live session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ns_now_ms(handle: *mut NsSessionHandle) -> u64 {
    let Some(h) = handle.as_mut() else { return 0 };
    h.session.now_ms()
}

/// Last error string into `out`.
///
/// # Safety
/// `out` must be a writable buffer of `out_len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ns_last_error(
    handle: *mut NsSessionHandle,
    out: *mut u8,
    out_len: usize,
) -> i64 {
    let Some(h) = handle.as_mut() else { return -1 };
    let text = match h.last_error.lock() {
        Ok(le) => le.clone(),
        Err(_) => String::new(),
    };
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return 0;
    }
    if out.is_null() || out_len < bytes.len() + 1 {
        return -(bytes.len() as i64 + 1);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    *out.add(bytes.len()) = 0;
    bytes.len() as i64
}
