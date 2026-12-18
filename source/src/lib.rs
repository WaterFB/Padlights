//! PadLights: sends the game's light-bar colour to the connected RGB controller.
//!
//! Built-in support (wired or 2.4 GHz, when the pad shows its vendor HID
//! interface):
//!   - GameSir Super Nova          (wired 3537:100E, dongle 3537:103E)
//!   - GameSir Tarantula Pro       (dongle 3537:103E)
//!   - GameSir Cyclone 2           (3537:0575, 100B, 1053, 101D, 102A)
//!   - GameSir G7 Pro 8K PC        (10C7/10C8, 10C5/10C6, 1032/1033,
//!                                  10B7/10B9, 1034/1035, 0913/0914)
//!   - GameSir Nova 2 Lite         (wired 3537:100F, dongle 3537:1098)
//!
//! Any other pad that takes a simple HID output report can be added in
//! `PadLights.ini` next to this DLL (see the example file).
//!
//! Sony pads (DualShock 4, DualSense, DualSense Edge) are already driven by
//! the engine itself, so this mod does not touch them.
//!
//! The mod reads the title's PlayStation light-bar effects (effect target 4 of
//! the pad apply list) in the game process, the same way as the original
//! GameSir-only mod. It does not change the game or the engine. Rumble is the
//! game's normal XInput rumble and needs nothing from this mod.

#![allow(non_snake_case, non_camel_case_types)]

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type Handle = *mut c_void;
type Bool = i32;
type Boolean = u8;

const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const OPEN_EXISTING: u32 = 3;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_GUARD: u32 = 0x100;
const MEM_COMMIT: u32 = 0x1000;
const DIGCF_PRESENT: u32 = 0x02;
const DIGCF_DEVICEINTERFACE: u32 = 0x10;
const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;

// The game's pad apply list (game build 1.0.2.1).
const APPLY_RVA: usize = 0x00c1_6250;
const APPLY_SLOT_RVA: usize = 0x065f_1cf0;
const IMAGE_MAX: usize = 0x0b06_c200;

// The first bytes of the title's pad apply function in build 1.0.2.1. Used
// only if the image headers are not mapped, to find the image base.
const APPLY_PROLOGUE: [u8; 24] = [
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0xc5, 0xf8, 0x29, 0x74,
    0x24, 0x20, 0x8b, 0x5a, 0x08, 0x48, 0x85, 0xdb, 0x0f,
];

const GAMESIR_VID: u16 = 0x3537;
const GAMESIR_JOYUNI_PAGE: u16 = 0xFFA0; // Super Nova / Tarantula Pro
const GAMESIR_REG_PAGE: u16 = 0xFFF0; // Cyclone 2 / G7 Pro 8K
const GAMESIR_NOVA2LITE_PAGE: u16 = 0xFF7A; // Nova 2 Lite

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
struct MemoryBasicInformation {
    base_address: *mut c_void,
    allocation_base: *mut c_void,
    allocation_protect: u32,
    partition_id: u16,
    _pad: u16,
    region_size: usize,
    state: u32,
    protect: u32,
    typ: u32,
}

#[repr(C)]
struct SpDeviceInterfaceData {
    cb_size: u32,
    interface_class_guid: Guid,
    flags: u32,
    reserved: usize,
}

#[repr(C)]
struct SpDeviceInterfaceDetailDataW {
    cb_size: u32,
    device_path: [u16; 1],
}

#[repr(C)]
struct HiddAttributes {
    size: u32,
    vendor_id: u16,
    product_id: u16,
    version_number: u16,
}

#[repr(C)]
struct HidpCaps {
    usage: u16,
    usage_page: u16,
    input_report_byte_length: u16,
    output_report_byte_length: u16,
    feature_report_byte_length: u16,
    reserved: [u16; 17],
    number_link_collection_nodes: u16,
    number_input_button_caps: u16,
    number_input_value_caps: u16,
    number_input_data_indices: u16,
    number_output_button_caps: u16,
    number_output_value_caps: u16,
    number_output_data_indices: u16,
    number_feature_button_caps: u16,
    number_feature_value_caps: u16,
    number_feature_data_indices: u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> Handle;
    fn ReadProcessMemory(
        process: Handle,
        address: *const c_void,
        buffer: *mut c_void,
        size: usize,
        read: *mut usize,
    ) -> Bool;
    fn VirtualQuery(
        address: *const c_void,
        info: *mut MemoryBasicInformation,
        size: usize,
    ) -> usize;
    fn VirtualProtect(address: *mut c_void, size: usize, new: u32, old: *mut u32) -> Bool;
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetModuleFileNameW(module: Handle, name: *mut u16, size: u32) -> u32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *mut c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn WriteFile(
        file: Handle,
        buffer: *const c_void,
        size: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> Bool;
    fn CloseHandle(object: Handle) -> Bool;
    fn CreateThread(
        attributes: *mut c_void,
        stack: usize,
        start: unsafe extern "system" fn(*mut c_void) -> u32,
        parameter: *mut c_void,
        flags: u32,
        id: *mut u32,
    ) -> Handle;
    fn DisableThreadLibraryCalls(module: Handle) -> Bool;
    fn Sleep(ms: u32);
}

fn sleep_ms(ms: u32) {
    unsafe { Sleep(ms) }
}

#[link(name = "hid")]
extern "system" {
    fn HidD_GetHidGuid(guid: *mut Guid);
    fn HidD_GetAttributes(handle: Handle, attributes: *mut HiddAttributes) -> Boolean;
    fn HidD_GetPreparsedData(handle: Handle, data: *mut *mut c_void) -> Boolean;
    fn HidP_GetCaps(data: *mut c_void, caps: *mut HidpCaps) -> i32;
    fn HidD_FreePreparsedData(data: *mut c_void) -> Boolean;
}

#[link(name = "setupapi")]
extern "system" {
    fn SetupDiGetClassDevsW(
        class: *const Guid,
        enumerator: *const u16,
        parent: *mut c_void,
        flags: u32,
    ) -> Handle;
    fn SetupDiEnumDeviceInterfaces(
        set: Handle,
        info: *mut c_void,
        class: *const Guid,
        index: u32,
        interface: *mut SpDeviceInterfaceData,
    ) -> Bool;
    fn SetupDiGetDeviceInterfaceDetailW(
        set: Handle,
        interface: *mut SpDeviceInterfaceData,
        detail: *mut SpDeviceInterfaceDetailDataW,
        detail_size: u32,
        required: *mut u32,
        info: *mut c_void,
    ) -> Bool;
    fn SetupDiDestroyDeviceInfoList(set: Handle) -> Bool;
}

static DLL_INSTANCE: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_APPLY: AtomicUsize = AtomicUsize::new(0);
static GAME_BASE: AtomicUsize = AtomicUsize::new(0);
static HOOKED: AtomicBool = AtomicBool::new(false);
static COLOR: AtomicU32 = AtomicU32::new(0);
static HAS_COLOR: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static CHANGE_COUNT: AtomicU32 = AtomicU32::new(0);
static LIGHT_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static TARGETS_SEEN: AtomicU32 = AtomicU32::new(0);
static LARP_RANGE: OnceLock<Option<(usize, usize)>> = OnceLock::new();
static LOG_LOCK: Mutex<()> = Mutex::new(());
static CONFIG: OnceLock<Config> = OnceLock::new();

// ---------------------------------------------------------------------------
// Log and folder helpers
// ---------------------------------------------------------------------------

fn dll_path() -> Option<PathBuf> {
    let module = DLL_INSTANCE.load(Ordering::SeqCst) as Handle;
    if module.is_null() {
        return None;
    }
    let mut buffer = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(module, buffer.as_mut_ptr(), buffer.len() as u32) };
    if len == 0 {
        return None;
    }
    let text = String::from_utf16_lossy(&buffer[..len as usize]);
    Some(PathBuf::from(text))
}

fn dll_dir() -> Option<PathBuf> {
    Some(dll_path()?.parent()?.to_path_buf())
}

fn log(message: &str) {
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(dir) = dll_dir() else { return };
    let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("PadLights.log"))
    else {
        return;
    };
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let _ = writeln!(file, "[{seconds}] {message}");
}

// ---------------------------------------------------------------------------
// Settings and custom pads (PadLights.ini beside the DLL)
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum Item {
    Lit(u8),
    R,
    G,
    B,
    H,
    S,
    V,
}

#[derive(Clone, Default)]
struct CustomPad {
    name: String,
    vid: Option<u16>,
    pid: Option<u16>,
    usage_page: Option<u16>,
    length: Option<usize>,
    gap_ms: u64,
    init: Vec<Vec<Item>>,
    update: Vec<Vec<Item>>,
}

impl CustomPad {
    fn valid(&self) -> bool {
        self.vid.is_some() && self.pid.is_some() && !self.update.is_empty()
    }
}

#[derive(Clone, Default)]
struct Config {
    pin: Option<(u16, u16)>,
    colour: Option<u32>,
    custom: Vec<CustomPad>,
}

fn parse_hex_u16(text: &str) -> Option<u16> {
    let t = text.trim();
    let t = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    u16::from_str_radix(t, 16).ok()
}

fn parse_colour_hex(text: &str) -> Option<u32> {
    let t = text.trim().trim_start_matches('#');
    if t.len() != 6 || !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(t, 16).ok()
}

fn parse_template(text: &str) -> Option<Vec<Item>> {
    let mut out = Vec::new();
    for token in text.split(|c: char| c.is_whitespace() || c == ',') {
        if token.is_empty() {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        match lower.as_str() {
            "{r}" => out.push(Item::R),
            "{g}" => out.push(Item::G),
            "{b}" => out.push(Item::B),
            "{h}" => out.push(Item::H),
            "{s}" => out.push(Item::S),
            "{v}" => out.push(Item::V),
            _ => {
                let t = lower.strip_prefix("0x").unwrap_or(&lower);
                let t = t.strip_prefix('$').unwrap_or(t);
                let byte = u8::from_str_radix(t, 16).ok()?;
                out.push(Item::Lit(byte));
            }
        }
    }
    Some(out)
}

impl Config {
    fn load() -> Config {
        let mut cfg = Config::default();
        let Some(dir) = dll_dir() else { return cfg };
        let path = dir.join("PadLights.ini");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return cfg;
        };
        let mut in_settings = false;
        let mut pad: Option<CustomPad> = None;
        let finish = |pad: &mut Option<CustomPad>, cfg: &mut Config| {
            if let Some(p) = pad.take() {
                if p.valid() {
                    cfg.custom.push(p);
                }
            }
        };
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                finish(&mut pad, &mut cfg);
                let name = line[1..line.len() - 1].trim().to_ascii_lowercase();
                if name == "settings" {
                    in_settings = true;
                } else if name.starts_with("pad.") || name.starts_with("pad ") {
                    in_settings = false;
                    let label = name[4..].trim().to_string();
                    let mut p = CustomPad::default();
                    p.name = if label.is_empty() { "Custom pad".into() } else { label };
                    pad = Some(p);
                } else {
                    in_settings = false;
                }
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            if in_settings {
                match key.as_str() {
                    "device" => {
                        let v = value.trim();
                        if !v.eq_ignore_ascii_case("auto") && !v.is_empty() {
                            if let Some((a, b)) = v.split_once(':') {
                                if let (Some(vid), Some(pid)) = (parse_hex_u16(a), parse_hex_u16(b)) {
                                    cfg.pin = Some((vid, pid));
                                }
                            }
                        }
                    }
                    "colour" | "color" => {
                        if let Some(c) = parse_colour_hex(value) {
                            cfg.colour = Some(c);
                        }
                    }
                    _ => {}
                }
            } else if let Some(p) = pad.as_mut() {
                match key.as_str() {
                    "name" => p.name = value.to_string(),
                    "vid" => p.vid = parse_hex_u16(value),
                    "pid" => p.pid = parse_hex_u16(value),
                    "usage_page" | "usage" => p.usage_page = parse_hex_u16(value),
                    "length" | "output_len" => p.length = value.parse::<usize>().ok(),
                    "gap_ms" | "delay_ms" => p.gap_ms = value.parse::<u64>().unwrap_or(0),
                    "init" => {
                        if let Some(t) = parse_template(value) {
                            p.init.push(t);
                        }
                    }
                    "update" | "frame" => {
                        if let Some(t) = parse_template(value) {
                            p.update.push(t);
                        }
                    }
                    _ => {}
                }
            }
        }
        finish(&mut pad, &mut cfg);
        cfg
    }
}

fn config() -> &'static Config {
    CONFIG.get_or_init(Config::load)
}

// ---------------------------------------------------------------------------
// Colour maths
// ---------------------------------------------------------------------------

fn rgb_parts(colour: u32) -> (u8, u8, u8) {
    (
        ((colour >> 16) & 0xFF) as u8,
        ((colour >> 8) & 0xFF) as u8,
        (colour & 0xFF) as u8,
    )
}

/// Hue in degrees 0..360, saturation 0..1, value 0..1.
fn rgb_to_hsv(colour: u32) -> (f32, f32, f32) {
    let (r8, g8, b8) = rgb_parts(colour);
    let r = r8 as f32 / 255.0;
    let g = g8 as f32 / 255.0;
    let b = b8 as f32 / 255.0;
    let maximum = r.max(g).max(b);
    let minimum = r.min(g).min(b);
    let delta = maximum - minimum;
    let mut hue = 0.0f32;
    if delta > 0.0 {
        if maximum == r {
            hue = ((g - b) / delta) % 6.0;
        } else if maximum == g {
            hue = (b - r) / delta + 2.0;
        } else {
            hue = (r - g) / delta + 4.0;
        }
        hue *= 60.0;
        if hue < 0.0 {
            hue += 360.0;
        }
    }
    let saturation = if maximum > 0.0 { delta / maximum } else { 0.0 };
    (hue, saturation, maximum)
}

/// GameSir 8-bit hue, saturation 0..100, value 0..100. Non-black colours keep
/// a minimum brightness of 28 so the LEDs stay visible.
fn hsv8(colour: u32) -> (u8, u8, u8) {
    let (hue, sat, val) = rgb_to_hsv(colour);
    let h8 = ((hue / 360.0) * 255.0).round() as u8;
    let s8 = (sat * 100.0).round().clamp(0.0, 100.0) as u8;
    let mut v8 = (val * 100.0).round().clamp(0.0, 100.0) as u8;
    if (colour & 0x00FF_FFFF) != 0 && v8 < 28 {
        v8 = 28;
    }
    (h8, s8, v8)
}

/// Hue in degrees 0..359, saturation 0..100, value 0..100.
fn hsv_deg(colour: u32) -> (u16, u8, u8) {
    let (hue, sat, val) = rgb_to_hsv(colour);
    let deg = (hue.round() as i32).clamp(0, 359) as u16;
    let s8 = (sat * 100.0).round().clamp(0.0, 100.0) as u8;
    let mut v8 = (val * 100.0).round().clamp(0.0, 100.0) as u8;
    if (colour & 0x00FF_FFFF) != 0 && v8 < 28 {
        v8 = 28;
    }
    (deg, s8, v8)
}

fn resolve_template(items: &[Item], colour: u32) -> Vec<u8> {
    let (h, s, v) = hsv8(colour);
    let (r, g, b) = rgb_parts(colour);
    items
        .iter()
        .map(|item| match item {
            Item::Lit(byte) => *byte,
            Item::R => r,
            Item::G => g,
            Item::B => b,
            Item::H => h,
            Item::S => s,
            Item::V => v,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Controller families
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Family {
    /// Super Nova / Tarantula Pro: 32-byte report 0x07 on vendor page 0xFFA0.
    JoyUni,
    /// Cyclone 2: bare register write on report 0x0F (64 bytes), LED bank 0x20.
    Cyclone,
    /// G7 Pro 8K PC: same register write, static mode + 4-quadrant ring.
    G7Pro8k,
    /// Nova 2 Lite: unnumbered 64-byte report on vendor page 0xFF7A.
    Nova2Lite,
    /// User-defined pad from PadLights.ini.
    Custom(usize),
}

struct Builtin {
    vid: u16,
    pid: u16,
    usage_page: u16,
    /// 0 = any output report length; otherwise the exact HID output length.
    out_len: u16,
    family: Family,
    name: &'static str,
}

const BUILTIN: &[Builtin] = &[
    // --- Super Nova / Tarantula Pro (shared JoyUni protocol) ---
    Builtin { vid: GAMESIR_VID, pid: 0x100E, usage_page: GAMESIR_JOYUNI_PAGE, out_len: 0, family: Family::JoyUni, name: "GameSir Super Nova" },
    Builtin { vid: GAMESIR_VID, pid: 0x103E, usage_page: GAMESIR_JOYUNI_PAGE, out_len: 0, family: Family::JoyUni, name: "GameSir Super Nova / Tarantula Pro (dongle)" },
    // --- Cyclone 2 ---
    Builtin { vid: GAMESIR_VID, pid: 0x0575, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::Cyclone, name: "GameSir Cyclone 2" },
    Builtin { vid: GAMESIR_VID, pid: 0x100B, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::Cyclone, name: "GameSir Cyclone 2" },
    Builtin { vid: GAMESIR_VID, pid: 0x1053, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::Cyclone, name: "GameSir Cyclone 2" },
    Builtin { vid: GAMESIR_VID, pid: 0x101D, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::Cyclone, name: "GameSir Cyclone 2" },
    Builtin { vid: GAMESIR_VID, pid: 0x102A, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::Cyclone, name: "GameSir Cyclone 2" },
    // --- G7 Pro 8K PC ---
    Builtin { vid: GAMESIR_VID, pid: 0x10C7, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::G7Pro8k, name: "GameSir G7 Pro 8K PC" },
    Builtin { vid: GAMESIR_VID, pid: 0x10C8, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::G7Pro8k, name: "GameSir G7 Pro 8K PC" },
    Builtin { vid: GAMESIR_VID, pid: 0x10C5, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::G7Pro8k, name: "GameSir G7 Pro 8K PC" },
    Builtin { vid: GAMESIR_VID, pid: 0x10C6, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::G7Pro8k, name: "GameSir G7 Pro 8K PC" },
    Builtin { vid: GAMESIR_VID, pid: 0x1032, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::G7Pro8k, name: "GameSir G7 Pro 8K PC" },
    Builtin { vid: GAMESIR_VID, pid: 0x1033, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::G7Pro8k, name: "GameSir G7 Pro 8K PC" },
    Builtin { vid: GAMESIR_VID, pid: 0x10B7, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::G7Pro8k, name: "GameSir G7 Pro 8K PC" },
    Builtin { vid: GAMESIR_VID, pid: 0x10B9, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::G7Pro8k, name: "GameSir G7 Pro 8K PC" },
    Builtin { vid: GAMESIR_VID, pid: 0x1034, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::G7Pro8k, name: "GameSir G7 Pro 8K PC" },
    Builtin { vid: GAMESIR_VID, pid: 0x1035, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::G7Pro8k, name: "GameSir G7 Pro 8K PC" },
    Builtin { vid: GAMESIR_VID, pid: 0x0913, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::G7Pro8k, name: "GameSir G7 Pro 8K PC" },
    Builtin { vid: GAMESIR_VID, pid: 0x0914, usage_page: GAMESIR_REG_PAGE, out_len: 64, family: Family::G7Pro8k, name: "GameSir G7 Pro 8K PC" },
    // --- Nova 2 Lite ---
    Builtin { vid: GAMESIR_VID, pid: 0x100F, usage_page: GAMESIR_NOVA2LITE_PAGE, out_len: 0, family: Family::Nova2Lite, name: "GameSir Nova 2 Lite" },
    Builtin { vid: GAMESIR_VID, pid: 0x1098, usage_page: GAMESIR_NOVA2LITE_PAGE, out_len: 0, family: Family::Nova2Lite, name: "GameSir Nova 2 Lite (dongle)" },
];

fn match_pad(
    cfg: &Config,
    vid: u16,
    pid: u16,
    usage_page: u16,
    out_len: usize,
) -> Option<(Family, String)> {
    for (i, c) in cfg.custom.iter().enumerate() {
        if c.vid == Some(vid) && c.pid == Some(pid) {
            if let Some(page) = c.usage_page {
                if page != usage_page {
                    continue;
                }
            }
            return Some((Family::Custom(i), format!("{} ({vid:04X}:{pid:04X})", c.name)));
        }
    }
    for b in BUILTIN {
        if b.vid == vid && b.pid == pid && b.usage_page == usage_page {
            if b.out_len == 0 || b.out_len as usize == out_len {
                return Some((b.family, format!("{} ({:04X}:{:04X})", b.name, vid, pid)));
            }
        }
    }
    None
}

fn write_bytes(handle: Handle, bytes: &[u8]) -> bool {
    let mut written = 0u32;
    let ok = unsafe {
        WriteFile(
            handle,
            bytes.as_ptr() as *const c_void,
            bytes.len() as u32,
            &mut written,
            ptr::null_mut(),
        )
    };
    ok != 0 && written == bytes.len() as u32
}

fn padded(mut bytes: Vec<u8>, len: usize) -> Vec<u8> {
    if bytes.len() < len {
        bytes.resize(len, 0);
    }
    bytes
}

struct Device {
    handle: Handle,
    family: Family,
    out_len: usize,
    name: String,
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

impl Device {
    /// Write a numbered report: frame starts with its report ID and is padded
    /// to the HID output report length.
    fn write_report(&self, frame: &[u8]) -> bool {
        let len = self.out_len.max(frame.len()).max(8);
        let buf = padded(frame.to_vec(), len);
        write_bytes(self.handle, &buf)
    }

    /// Write a bare register write on report 0x0F (Cyclone 2, G7 Pro 8K):
    /// `0F 03 20 <addrHi> <addrLo> <len> <data...>`.
    fn write_reg(&self, addr: u16, data: &[u8]) -> bool {
        let mut frame = Vec::with_capacity(6 + data.len());
        frame.extend_from_slice(&[0x0F, 0x03, 0x20, (addr >> 8) as u8, addr as u8, data.len() as u8]);
        frame.extend_from_slice(data);
        self.write_report(&frame)
    }

    fn init(&mut self) -> bool {
        match self.family {
            Family::JoyUni => {
                // SetLightParam: brightness 100, speed 0, mode 1 (AlwaysOn).
                let ok = self.write_report(&[0x07, 0x06, 0x07, 0x01, 100, 0, 1]);
                sleep_ms(5);
                ok
            }
            Family::Cyclone => {
                // Brightness register 0x04 = 100%.
                let ok = self.write_reg(0x0004, &[100]);
                sleep_ms(60);
                ok
            }
            Family::G7Pro8k => {
                // Ring effect = Static (0x01), brightness 100%.
                let mut ok = self.write_reg(0x0000, &[0x01]);
                sleep_ms(40);
                if ok {
                    ok = self.write_reg(0x0001, &[100]);
                    sleep_ms(40);
                }
                ok
            }
            Family::Nova2Lite => true,
            Family::Custom(index) => {
                let cfg = config();
                let Some(custom) = cfg.custom.get(index) else {
                    return false;
                };
                let count = custom.init.len();
                for (i, tmpl) in custom.init.iter().enumerate() {
                    let bytes = resolve_template(tmpl, COLOR.load(Ordering::SeqCst));
                    let target = custom
                        .length
                        .unwrap_or(self.out_len.max(bytes.len()))
                        .max(bytes.len());
                    let buf = padded(bytes, target);
                    if !write_bytes(self.handle, &buf) {
                        return false;
                    }
                    if i + 1 < count && custom.gap_ms > 0 {
                        sleep_ms(custom.gap_ms as u32);
                    }
                }
                true
            }
        }
    }

    fn set_colour(&mut self, colour: u32) -> bool {
        match self.family {
            Family::JoyUni => {
                // SetLightColor: name + 4 x [hue, saturation, value]. Names:
                // Home 0, Left 2, Right 3, Panel 4 (Super Nova); ABXY 5 and
                // BAYX 6 (Tarantula Pro). Unknown names are ignored by the pad.
                let (h, s, v) = hsv8(colour);
                for name in [0u8, 2, 3, 4, 5, 6] {
                    let frame = [
                        0x07, 0x10, 0x07, 0x03, name, h, s, v, h, s, v, h, s, v, h, s, v,
                    ];
                    if !self.write_report(&frame) {
                        return false;
                    }
                    sleep_ms(3);
                }
                true
            }
            Family::Cyclone => {
                // Enter static mode (register 0x01), then each zone. Writes
                // need a gap, or the firmware silently drops some.
                let (r, g, b) = rgb_parts(colour);
                let mut payload = vec![0x01, 0x05, 0x0A, 0x32];
                for _ in 0..7 {
                    payload.extend_from_slice(&[r, g, b]);
                }
                payload.resize(0x3A, 0);
                if !self.write_reg(0x0001, &payload) {
                    return false;
                }
                sleep_ms(60);
                for reg in [0x0005u16, 0x0008, 0x000E, 0x0011] {
                    if !self.write_reg(reg, &[r, g, b]) {
                        return false;
                    }
                    sleep_ms(60);
                }
                true
            }
            Family::G7Pro8k => {
                // Home-ring quadrants: 4 bytes each = 16-bit big-endian hue in
                // degrees, saturation, value.
                let (hue, s, v) = hsv_deg(colour);
                let block = [(hue >> 8) as u8, (hue & 0xFF) as u8, s, v];
                for addr in [0x000Cu16, 0x0010, 0x0014, 0x0018] {
                    if !self.write_reg(addr, &block) {
                        return false;
                    }
                    sleep_ms(40);
                }
                true
            }
            Family::Nova2Lite => {
                // Unnumbered 64-byte report on page 0xFF7A; Windows wants a
                // leading 0x00 report ID byte, so the write is 65 bytes.
                let (r, g, b) = rgb_parts(colour);
                let mut payload = vec![0u8; 64];
                payload[0..9].copy_from_slice(&[0x05, 0x08, 0x0A, 0x01, 0x03, r, g, b, 0x00]);
                let sum = payload[0..9]
                    .iter()
                    .fold(0u8, |acc, &x| acc.wrapping_add(x));
                payload[9] = sum;
                let mut buf = vec![0u8; 65];
                buf[1..65].copy_from_slice(&payload);
                write_bytes(self.handle, &buf)
            }
            Family::Custom(index) => {
                let cfg = config();
                let Some(custom) = cfg.custom.get(index) else {
                    return false;
                };
                let count = custom.update.len();
                for (i, tmpl) in custom.update.iter().enumerate() {
                    let bytes = resolve_template(tmpl, colour);
                    let target = custom
                        .length
                        .unwrap_or(self.out_len.max(bytes.len()))
                        .max(bytes.len());
                    let buf = padded(bytes, target);
                    if !write_bytes(self.handle, &buf) {
                        return false;
                    }
                    if i + 1 < count && custom.gap_ms > 0 {
                        sleep_ms(custom.gap_ms as u32);
                    }
                }
                true
            }
        }
    }
}

fn read_caps(handle: Handle, caps: &mut HidpCaps) -> bool {
    unsafe {
        let mut preparsed: *mut c_void = ptr::null_mut();
        if HidD_GetPreparsedData(handle, &mut preparsed) == 0 {
            return false;
        }
        let status = HidP_GetCaps(preparsed, caps);
        HidD_FreePreparsedData(preparsed);
        status == HIDP_STATUS_SUCCESS
    }
}

/// Find the first connected pad that matches a built-in profile or a custom
/// entry from PadLights.ini, open it, and return it.
fn open_matching(cfg: &Config) -> Option<Device> {
    unsafe {
        let mut guid: Guid = std::mem::zeroed();
        HidD_GetHidGuid(&mut guid);
        let set = SetupDiGetClassDevsW(
            &guid,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if set == INVALID_HANDLE_VALUE || set.is_null() {
            return None;
        }
        let mut found: Option<Device> = None;
        let mut index = 0u32;
        loop {
            let mut interface: SpDeviceInterfaceData = std::mem::zeroed();
            interface.cb_size = std::mem::size_of::<SpDeviceInterfaceData>() as u32;
            if SetupDiEnumDeviceInterfaces(set, ptr::null_mut(), &guid, index, &mut interface) == 0 {
                break;
            }
            index += 1;
            let mut detail = vec![0u64; 256];
            let detail_ptr = detail.as_mut_ptr() as *mut SpDeviceInterfaceDetailDataW;
            (*detail_ptr).cb_size = std::mem::size_of::<SpDeviceInterfaceDetailDataW>() as u32;
            let mut needed = 0u32;
            if SetupDiGetDeviceInterfaceDetailW(
                set,
                &mut interface,
                detail_ptr,
                2048,
                &mut needed,
                ptr::null_mut(),
            ) == 0
            {
                continue;
            }
            let path = (detail_ptr as *const u8).add(4) as *const u16;
            let mut path_len = 0usize;
            while path_len < 1024 && *path.add(path_len) != 0 {
                path_len += 1;
            }
            let path_slice = std::slice::from_raw_parts(path, path_len + 1);

            // Probe with no access first, so only supported pads are opened
            // for writing.
            let probe = CreateFileW(
                path_slice.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null_mut(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            );
            if probe == INVALID_HANDLE_VALUE {
                continue;
            }
            let mut attributes: HiddAttributes = std::mem::zeroed();
            attributes.size = std::mem::size_of::<HiddAttributes>() as u32;
            let mut caps: HidpCaps = std::mem::zeroed();
            let ok = HidD_GetAttributes(probe, &mut attributes) != 0
                && read_caps(probe, &mut caps);
            CloseHandle(probe);
            if !ok {
                continue;
            }
            if let Some((pin_vid, pin_pid)) = cfg.pin {
                if attributes.vendor_id != pin_vid || attributes.product_id != pin_pid {
                    continue;
                }
            }
            let out_len = caps.output_report_byte_length as usize;
            let Some((family, name)) = match_pad(
                cfg,
                attributes.vendor_id,
                attributes.product_id,
                caps.usage_page,
                out_len,
            ) else {
                continue;
            };
            let mut handle = CreateFileW(
                path_slice.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null_mut(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                handle = CreateFileW(
                    path_slice.as_ptr(),
                    GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    ptr::null_mut(),
                    OPEN_EXISTING,
                    0,
                    ptr::null_mut(),
                );
            }
            if handle == INVALID_HANDLE_VALUE {
                continue;
            }
            found = Some(Device {
                handle,
                family,
                out_len,
                name,
            });
            break;
        }
        SetupDiDestroyDeviceInfoList(set);
        found
    }
}

// ---------------------------------------------------------------------------
// Game hook (unchanged logic from the GameSir-only mod)
// ---------------------------------------------------------------------------

fn read_self(address: usize, buffer: &mut [u8]) -> bool {
    if buffer.is_empty() {
        return true;
    }
    let mut read = 0usize;
    unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as *const c_void,
            buffer.as_mut_ptr() as *mut c_void,
            buffer.len(),
            &mut read,
        ) != 0
            && read == buffer.len()
    }
}

fn larp_range() -> Option<(usize, usize)> {
    *LARP_RANGE.get_or_init(|| unsafe {
        let module = GetModuleHandleW(ptr::null());
        if module.is_null() {
            return None;
        }
        let base = module as usize;
        let mut dos = [0u8; 64];
        if !read_self(base, &mut dos) || u16::from_le_bytes([dos[0], dos[1]]) != 0x5A4D {
            return None;
        }
        let lfanew = u32::from_le_bytes([dos[0x3c], dos[0x3d], dos[0x3e], dos[0x3f]]) as usize;
        if lfanew < 0x40 || lfanew > 0x1000 {
            return None;
        }
        let mut nt = [0u8; 0x108];
        if !read_self(base + lfanew, &mut nt) || &nt[0..4] != b"PE\0\0" {
            return None;
        }
        let size = u32::from_le_bytes([nt[80], nt[81], nt[82], nt[83]]) as usize;
        if size == 0 {
            return None;
        }
        Some((base, base.saturating_add(size)))
    })
}

fn valid_slot(base: usize) -> bool {
    let Some(slot) = base.checked_add(APPLY_SLOT_RVA) else {
        return false;
    };
    let mut bytes = [0u8; 8];
    if !read_self(slot, &mut bytes) {
        return false;
    }
    let pointer = usize::from_le_bytes(bytes);
    if pointer == 0 {
        return false;
    }
    let in_game = pointer >= base && pointer < base.saturating_add(IMAGE_MAX);
    let in_larp = larp_range().is_some_and(|(start, end)| pointer >= start && pointer < end);
    in_game || in_larp
}

fn check_image(base: usize) -> Option<usize> {
    if base < 0x10000 || base % 0x1000 != 0 {
        return None;
    }
    let mut dos = [0u8; 64];
    if !read_self(base, &mut dos) || u16::from_le_bytes([dos[0], dos[1]]) != 0x5A4D {
        return None;
    }
    let lfanew = u32::from_le_bytes([dos[0x3c], dos[0x3d], dos[0x3e], dos[0x3f]]) as usize;
    if lfanew < 0x40 || lfanew > 0x1000 {
        return None;
    }
    let mut nt = [0u8; 0x108];
    if !read_self(base + lfanew, &mut nt) || &nt[0..4] != b"PE\0\0" {
        return None;
    }
    if u16::from_le_bytes([nt[4], nt[5]]) != 0x8664
        || u16::from_le_bytes([nt[24], nt[25]]) != 0x20B
    {
        return None;
    }
    let size = u32::from_le_bytes([nt[80], nt[81], nt[82], nt[83]]) as usize;
    if !(0x0400_0000..=0x0C00_0000).contains(&size) {
        return None;
    }
    if !valid_slot(base) {
        return None;
    }
    Some(base)
}

fn find_game_image() -> Option<usize> {
    // The title's preferred base; larp usually maps it there.
    if let Some(base) = check_image(0x1_4000_0000) {
        return Some(base);
    }

    let mut address = 0usize;
    while address < 0x0000_7fff_ffff_ffff {
        let mut info: MemoryBasicInformation = unsafe { std::mem::zeroed() };
        let written = unsafe {
            VirtualQuery(
                address as *const c_void,
                &mut info,
                std::mem::size_of::<MemoryBasicInformation>(),
            )
        };
        if written == 0 {
            break;
        }
        let base = info.base_address as usize;
        let size = info.region_size;
        if size == 0 {
            break;
        }
        if info.state == MEM_COMMIT
            && (info.protect & (PAGE_NOACCESS | PAGE_GUARD)) == 0
            && check_image(base).is_some()
        {
            return Some(base);
        }
        let next = base.saturating_add(size);
        if next <= base {
            break;
        }
        address = next;
    }
    None
}

fn scan_for_apply() -> Option<usize> {
    let mut address = 0usize;
    while address < 0x0000_7fff_ffff_ffff {
        let mut info: MemoryBasicInformation = unsafe { std::mem::zeroed() };
        let written = unsafe {
            VirtualQuery(
                address as *const c_void,
                &mut info,
                std::mem::size_of::<MemoryBasicInformation>(),
            )
        };
        if written == 0 {
            break;
        }
        let base = info.base_address as usize;
        let size = info.region_size;
        if size == 0 {
            break;
        }
        let readable = info.state == MEM_COMMIT
            && (info.protect & (PAGE_NOACCESS | PAGE_GUARD)) == 0;
        let executable = info.protect & 0xF0 != 0; // PAGE_EXECUTE*
        if readable && executable && size > APPLY_PROLOGUE.len() {
            let mut buffer = vec![0u8; 256 * 1024];
            let mut offset = 0usize;
            while offset < size {
                let chunk = buffer.len().min(size - offset);
                if read_self(base + offset, &mut buffer[..chunk]) && chunk >= APPLY_PROLOGUE.len() {
                    for i in 0..=chunk - APPLY_PROLOGUE.len() {
                        if buffer[i..i + APPLY_PROLOGUE.len()] == APPLY_PROLOGUE {
                            let function = base + offset + i;
                            if function >= APPLY_RVA {
                                let image_base = function - APPLY_RVA;
                                if valid_slot(image_base) {
                                    return Some(image_base);
                                }
                            }
                        }
                    }
                }
                if chunk <= APPLY_PROLOGUE.len() {
                    break;
                }
                offset += chunk - (APPLY_PROLOGUE.len() - 1);
            }
        }
        let next = base.saturating_add(size);
        if next <= base {
            break;
        }
        address = next;
    }
    None
}

unsafe extern "system" fn pad_apply_hook(pad: *mut c_void, list: *const c_void) -> u8 {
    let original = ORIGINAL_APPLY.load(Ordering::Acquire);
    if original == 0 {
        return 0;
    }
    let function: unsafe extern "system" fn(*mut c_void, *const c_void) -> u8 =
        std::mem::transmute(original);
    let result = function(pad, list);
    // larp reads the effects after the title applied them, too.
    parse_lightbar(list);
    result
}

unsafe fn parse_lightbar(list: *const c_void) {
    if list.is_null() {
        return;
    }
    let base = GAME_BASE.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    let objects = unsafe { ptr::read_unaligned(list as *const *const *const c_void) };
    if objects.is_null() {
        return;
    }
    let count = unsafe { ptr::read_unaligned((list as *const u8).add(8) as *const u32) };
    if count == 0 || count > 64 {
        return;
    }
    for index in 0..count as usize {
        let object = unsafe { ptr::read_unaligned(objects.add(index)) };
        if object.is_null() {
            continue;
        }
        let vtable = unsafe { ptr::read_unaligned(object as *const usize) };
        let Some(vtable_end) = vtable.checked_add(16) else {
            continue;
        };
        if vtable < base || vtable_end > base.saturating_add(IMAGE_MAX) {
            continue;
        }
        let getter = unsafe { ptr::read_unaligned((vtable as *const usize).add(1)) };
        if getter < base || getter >= base.saturating_add(IMAGE_MAX) {
            continue;
        }
        let target = unsafe { ptr::read_unaligned((object as *const u8).add(8) as *const u32) };
        if target < 32 {
            TARGETS_SEEN.fetch_or(1u32 << target, Ordering::Relaxed);
        }
        if target != 4 {
            continue;
        }
        let getter: unsafe extern "system" fn(*const c_void) -> i32 =
            unsafe { std::mem::transmute(getter) };
        let kind = unsafe { getter(object) };
        let values = unsafe { ptr::read_unaligned((object as *const u8).add(0x10) as *const [u8; 16]) };
        let colour = match kind {
            1 => Some(((values[0] as u32) << 16) | ((values[1] as u32) << 8) | values[2] as u32),
            2 => Some(0x0000_0040),
            _ => None,
        };
        if let Some(colour) = colour {
            set_colour(colour);
        }
    }
}

fn set_colour(colour: u32) {
    let previous = COLOR.swap(colour, Ordering::SeqCst);
    let first = !HAS_COLOR.swap(true, Ordering::SeqCst);
    if first || previous != colour {
        CHANGE_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

fn install_hook(base: usize) -> bool {
    if HOOKED.load(Ordering::SeqCst) {
        return true;
    }
    let Some(slot) = base.checked_add(APPLY_SLOT_RVA) else {
        return false;
    };
    let mut bytes = [0u8; 8];
    if !read_self(slot, &mut bytes) {
        return false;
    }
    let original = usize::from_le_bytes(bytes);
    if original == 0 {
        return false;
    }
    let in_game = original >= base && original < base.saturating_add(IMAGE_MAX);
    let in_larp = larp_range().is_some_and(|(start, end)| original >= start && original < end);
    if !in_game && !in_larp {
        return false;
    }
    let mut old = 0u32;
    if unsafe { VirtualProtect(slot as *mut c_void, 8, PAGE_READWRITE, &mut old) } == 0 {
        return false;
    }
    unsafe {
        ptr::write_volatile(slot as *mut usize, pad_apply_hook as *const () as usize)
    };
    let mut restored = 0u32;
    unsafe { VirtualProtect(slot as *mut c_void, 8, old, &mut restored) };
    ORIGINAL_APPLY.store(original, Ordering::SeqCst);
    HOOKED.store(true, Ordering::SeqCst);
    log(&format!(
        "hook installed at image base {base:#x} (original {original:#x})"
    ));
    true
}

// ---------------------------------------------------------------------------
// Worker thread
// ---------------------------------------------------------------------------

unsafe extern "system" fn worker(_: *mut c_void) -> u32 {
    log("PadLights 1.0 loaded; waiting for the game image");
    let cfg = config();
    if cfg.pin.is_some() {
        log("PadLights.ini: device is pinned");
    }
    for c in &cfg.custom {
        log(&format!(
            "PadLights.ini: custom pad '{}' ({:04X}:{:04X})",
            c.name,
            c.vid.unwrap_or(0),
            c.pid.unwrap_or(0)
        ));
    }

    // Fixed colour for testing or for a steady light: PAD_LIGHTS_TEST_COLOR,
    // the old GAMESIR_LIGHTS_TEST_COLOR, or [settings] colour in the ini.
    let env_colour = std::env::var("PAD_LIGHTS_TEST_COLOR")
        .ok()
        .and_then(|t| parse_colour_hex(&t))
        .or_else(|| {
            std::env::var("GAMESIR_LIGHTS_TEST_COLOR")
                .ok()
                .and_then(|t| parse_colour_hex(&t))
        });
    if let Some(colour) = env_colour.or(cfg.colour) {
        COLOR.store(colour, Ordering::SeqCst);
        HAS_COLOR.store(true, Ordering::SeqCst);
        log(&format!("fixed colour #{colour:06x}"));
    }

    let mut pad: Option<Device> = None;
    let mut last_colour = u32::MAX;
    let mut last_find = Instant::now() - Duration::from_secs(10);
    let mut next_pattern = Instant::now() + Duration::from_secs(5);
    let mut next_pad_try = Instant::now();
    let mut last_targets = 0u32;
    let mut pad_miss_logged = false;

    loop {
        if STOP.load(Ordering::SeqCst) {
            break;
        }

        if GAME_BASE.load(Ordering::SeqCst) == 0 && last_find.elapsed() >= Duration::from_secs(1)
        {
            last_find = Instant::now();
            if let Some(base) = find_game_image() {
                GAME_BASE.store(base, Ordering::SeqCst);
                log(&format!("game image found at {base:#x}"));
            } else if Instant::now() >= next_pattern {
                if let Some(base) = scan_for_apply() {
                    GAME_BASE.store(base, Ordering::SeqCst);
                    log(&format!("game image found by code scan at {base:#x}"));
                }
                next_pattern = Instant::now() + Duration::from_secs(10);
            }
        }

        if GAME_BASE.load(Ordering::SeqCst) != 0 && !HOOKED.load(Ordering::SeqCst) {
            install_hook(GAME_BASE.load(Ordering::SeqCst));
        }

        let targets = TARGETS_SEEN.load(Ordering::Relaxed);
        if targets != last_targets {
            log(&format!("effect targets seen: {targets:#010b}"));
            last_targets = targets;
        }

        if HAS_COLOR.load(Ordering::SeqCst) {
            if pad.is_none() && Instant::now() >= next_pad_try {
                next_pad_try = Instant::now() + Duration::from_secs(1);
                if let Some(mut device) = open_matching(cfg) {
                    let name = device.name.clone();
                    if device.init() {
                        log(&format!("connected: {name}"));
                        pad = Some(device);
                        last_colour = u32::MAX;
                        pad_miss_logged = false;
                    } else {
                        log(&format!("{name}: setup write failed; will keep trying"));
                    }
                } else if !pad_miss_logged {
                    pad_miss_logged = true;
                    log("no supported light controller found yet; will keep trying");
                }
            }
            if let Some(device) = pad.as_mut() {
                let colour = COLOR.load(Ordering::SeqCst);
                if colour != last_colour {
                    if device.set_colour(colour) {
                        last_colour = colour;
                        let count = LIGHT_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
                        if count < 30 {
                            log(&format!("lights set to #{colour:06x} on {}", device.name));
                        }
                    } else {
                        log(&format!(
                            "{}: write failed (unplugged?); looking for a pad again",
                            device.name
                        ));
                        pad = None;
                        next_pad_try = Instant::now();
                    }
                }
            }
        }

        sleep_ms(30);
    }
    log("stopped");
    0
}

#[no_mangle]
pub unsafe extern "system" fn DllMain(module: Handle, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == 1 {
        DLL_INSTANCE.store(module as usize, Ordering::SeqCst);
        unsafe { DisableThreadLibraryCalls(module) };
        let mut id = 0u32;
        let thread = unsafe {
            CreateThread(
                ptr::null_mut(),
                0,
                worker,
                ptr::null_mut(),
                0,
                &mut id,
            )
        };
        if thread.is_null() {
            return 0;
        }
        unsafe { CloseHandle(thread) };
    } else if reason == 0 {
        STOP.store(true, Ordering::SeqCst);
    }
    1
}
