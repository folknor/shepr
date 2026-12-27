// Keep the keyboard libraries local to the display backend. xkbcommon-dl
// holds the libraries for the process lifetime. Each wrapper owns one
// reference, released by Drop. A state keeps its keymap alive as well.
use anyhow::{Context as _, Result};
pub use ffi::xkb_compose_status as Status;
pub use ffi::xkb_context_flags::XKB_CONTEXT_NO_DEFAULT_INCLUDES as CONTEXT_NO_DEFAULT_INCLUDES;
use ffi::xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS;
use ffi::xkb_state_component as Component;
pub use ffi::{
    XKB_MOD_NAME_ALT as MOD_NAME_ALT, XKB_MOD_NAME_CAPS as MOD_NAME_CAPS,
    XKB_MOD_NAME_CTRL as MOD_NAME_CTRL, XKB_MOD_NAME_LOGO as MOD_NAME_LOGO,
    XKB_MOD_NAME_SHIFT as MOD_NAME_SHIFT,
};
use std::ffi::{CStr, CString, OsStr, c_char};
use std::os::unix::ffi::OsStrExt;
use std::rc::Rc;
use xkbcommon_dl::{self as ffi, xkbcommon_compose_handle as compose, xkbcommon_handle as api};
pub use xkeysym::{KeyCode as Keycode, Keysym};

pub const STATE_MODS_EFFECTIVE: Component = Component::XKB_STATE_MODS_EFFECTIVE;
pub const STATE_LAYOUT_EFFECTIVE: Component = Component::XKB_STATE_LAYOUT_EFFECTIVE;

pub struct Context(*mut ffi::xkb_context);
pub struct Keymap(*mut ffi::xkb_keymap);
pub struct State(*mut ffi::xkb_state, Rc<Keymap>);
pub struct Compose(*mut ffi::xkb_compose_state);

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { (api().xkb_context_unref)(self.0) }
    }
}
impl Drop for Keymap {
    fn drop(&mut self) {
        unsafe { (api().xkb_keymap_unref)(self.0) }
    }
}
impl Drop for State {
    fn drop(&mut self) {
        unsafe { (api().xkb_state_unref)(self.0) }
    }
}
impl Drop for Compose {
    fn drop(&mut self) {
        unsafe { (compose().xkb_compose_state_unref)(self.0) }
    }
}

impl Context {
    pub fn new(flags: ffi::xkb_context_flags) -> Self {
        Self(unsafe { (api().xkb_context_new)(flags) })
    }
    pub fn get_raw_ptr(&self) -> *mut ffi::xkb_context {
        self.0
    }
    #[cfg(test)]
    pub unsafe fn from_raw_ptr(ptr: *mut ffi::xkb_context) -> Self {
        Self(ptr)
    }

    #[cfg(feature = "x11")]
    pub fn device_state(
        &self,
        connection: &x11rb::xcb_ffi::XCBConnection,
        id: i32,
    ) -> Result<State> {
        let x11 = ffi::x11::xkbcommon_x11_option().context("missing libxkbcommon-x11")?;
        let conn = connection.get_raw_xcb_connection();
        unsafe {
            let map =
                (x11.xkb_x11_keymap_new_from_device)(self.0, conn, id, XKB_KEYMAP_COMPILE_NO_FLAGS);
            anyhow::ensure!(!map.is_null(), "failed to load X11 keymap");
            let map = Rc::new(Keymap(map));
            let state = (x11.xkb_x11_state_new_from_device)(map.0, conn, id);
            anyhow::ensure!(!state.is_null(), "failed to load X11 keyboard state");
            Ok(State(state, map))
        }
    }

    #[cfg(feature = "wayland")]
    pub fn wayland_state(&self, fd: std::os::fd::OwnedFd, size: u32) -> Result<State> {
        use std::os::unix::fs::FileExt;
        let mut data = vec![0; size as usize];
        std::fs::File::from(fd).read_exact_at(&mut data, 0)?;
        let text = data
            .strip_suffix(&[0])
            .context("missing Wayland keymap terminator")?;
        let map = unsafe {
            (api().xkb_keymap_new_from_buffer)(
                self.0,
                text.as_ptr().cast(),
                text.len(),
                ffi::xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
                XKB_KEYMAP_COMPILE_NO_FLAGS,
            )
        };
        anyhow::ensure!(!map.is_null(), "failed to load Wayland keymap");
        Ok(State::new(&Rc::new(Keymap(map))))
    }
}

impl Keymap {
    // xkbcommon-dl doesn't expose this accessor. The returned name is
    // borrowed from the map and valid until the map is released.
    pub fn layout_get_name(&self, index: u32) -> &str {
        type Name = unsafe extern "C" fn(*mut ffi::xkb_keymap, u32) -> *const c_char;
        unsafe {
            let Ok(lib) = libloading::Library::new("libxkbcommon.so.0") else {
                return "";
            };
            let Ok(name) = lib.get::<Name>(b"xkb_keymap_layout_get_name") else {
                return "";
            };
            let ptr = name(self.0, index);
            if ptr.is_null() {
                ""
            } else {
                CStr::from_ptr(ptr).to_str().unwrap_or_default()
            }
        }
    }
}

impl State {
    pub fn new(map: &Rc<Keymap>) -> Self {
        let ptr = unsafe { (api().xkb_state_new)(map.0) };
        assert!(!ptr.is_null(), "failed to allocate XKB state");
        Self(ptr, Rc::clone(map))
    }
    pub fn get_keymap(&self) -> &Rc<Keymap> {
        &self.1
    }
    pub fn serialize_layout(&self, which: Component) -> u32 {
        unsafe { (api().xkb_state_serialize_layout)(self.0, which) }
    }
    #[cfg(feature = "x11")]
    pub fn serialize_mods(&self, which: Component) -> u32 {
        unsafe { (api().xkb_state_serialize_mods)(self.0, which) }
    }
    pub fn update_mask(
        &mut self,
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
        latch: u32,
        lock: u32,
    ) {
        unsafe {
            (api().xkb_state_update_mask)(self.0, depressed, latched, locked, group, latch, lock);
        }
    }
    pub fn mod_name_is_active(&self, name: &[u8], which: Component) -> bool {
        let name = CStr::from_bytes_with_nul(name).expect("XKB modifier name");
        unsafe { (api().xkb_state_mod_name_is_active)(self.0, name.as_ptr(), which) > 0 }
    }
    pub fn key_get_one_sym(&self, key: Keycode) -> Keysym {
        Keysym::new(unsafe { (api().xkb_state_key_get_one_sym)(self.0, key.raw()) })
    }
    pub fn key_get_utf32(&self, key: Keycode) -> u32 {
        unsafe { (api().xkb_state_key_get_utf32)(self.0, key.raw()) }
    }
    pub fn key_get_utf8(&self, key: Keycode) -> String {
        text(|p, n| unsafe { (api().xkb_state_key_get_utf8)(self.0, key.raw(), p, n) })
    }
}

fn text(read: impl Fn(*mut c_char, usize) -> i32) -> String {
    let mut buf = [0u8; 256];
    let len = read(buf.as_mut_ptr().cast(), buf.len());
    String::from_utf8_lossy(buf.get(..len as usize).unwrap_or_default()).into_owned()
}

pub fn keysym_get_name(sym: Keysym) -> String {
    text(|p, n| unsafe { (api().xkb_keysym_get_name)(sym.raw(), p, n) })
}

impl Compose {
    pub fn new(cx: &Context, locale: &OsStr) -> Option<Self> {
        let locale = CString::new(locale.as_bytes()).ok()?;
        let api = ffi::xkbcommon_compose_option()?;
        unsafe {
            let table = (api.xkb_compose_table_new_from_locale)(
                cx.0,
                locale.as_ptr(),
                ffi::xkb_compose_compile_flags::XKB_COMPOSE_COMPILE_NO_FLAGS,
            );
            if table.is_null() {
                return None;
            }
            let state = (api.xkb_compose_state_new)(
                table,
                ffi::xkb_compose_state_flags::XKB_COMPOSE_STATE_NO_FLAGS,
            );
            (api.xkb_compose_table_unref)(table);
            (!state.is_null()).then(|| Self(state))
        }
    }
    pub fn feed(&mut self, sym: Keysym) {
        unsafe {
            (compose().xkb_compose_state_feed)(self.0, sym.raw());
        }
    }
    pub fn reset(&mut self) {
        unsafe { (compose().xkb_compose_state_reset)(self.0) }
    }
    pub fn status(&self) -> Status {
        unsafe { (compose().xkb_compose_state_get_status)(self.0) }
    }
    pub fn utf8(&self) -> Option<String> {
        let s = text(|p, n| unsafe { (compose().xkb_compose_state_get_utf8)(self.0, p, n) });
        (!s.is_empty()).then_some(s)
    }
    pub fn keysym(&self) -> Option<Keysym> {
        let sym = unsafe { (compose().xkb_compose_state_get_one_sym)(self.0) };
        (sym != 0).then(|| Keysym::new(sym))
    }
}

#[cfg(feature = "x11")]
pub const STATE_MODS_LATCHED: Component = Component::XKB_STATE_MODS_LATCHED;
#[cfg(feature = "x11")]
pub const STATE_MODS_LOCKED: Component = Component::XKB_STATE_MODS_LOCKED;
#[cfg(feature = "x11")]
pub const STATE_LAYOUT_DEPRESSED: Component = Component::XKB_STATE_LAYOUT_DEPRESSED;
#[cfg(feature = "x11")]
pub const STATE_LAYOUT_LATCHED: Component = Component::XKB_STATE_LAYOUT_LATCHED;
#[cfg(feature = "x11")]
pub const STATE_LAYOUT_LOCKED: Component = Component::XKB_STATE_LAYOUT_LOCKED;

#[cfg(all(test, feature = "x11"))]
impl Keymap {
    pub fn test(layouts: &str, variant: &str) -> Rc<Self> {
        let cx = Context::new(ffi::xkb_context_flags::XKB_CONTEXT_NO_FLAGS);
        assert!(!cx.0.is_null());
        let layout = CString::new(layouts).expect("layouts");
        let variant = CString::new(variant).expect("variant");
        let names = ffi::xkb_rule_names {
            rules: c"".as_ptr(),
            model: c"pc105".as_ptr(),
            layout: layout.as_ptr(),
            variant: variant.as_ptr(),
            options: std::ptr::null(),
        };
        let ptr =
            unsafe { (api().xkb_keymap_new_from_names)(cx.0, &names, XKB_KEYMAP_COMPILE_NO_FLAGS) };
        assert!(!ptr.is_null());
        Rc::new(Self(ptr))
    }

    pub fn key_by_name(&self, name: &str) -> Option<Keycode> {
        type Find = unsafe extern "C" fn(*mut ffi::xkb_keymap, *const c_char) -> u32;
        unsafe {
            let lib = libloading::Library::new("libxkbcommon.so.0").ok()?;
            let find = lib.get::<Find>(b"xkb_keymap_key_by_name").ok()?;
            let code = find(self.0, CString::new(name).ok()?.as_ptr());
            (code != ffi::XKB_KEYCODE_INVALID).then(|| Keycode::new(code))
        }
    }
}
