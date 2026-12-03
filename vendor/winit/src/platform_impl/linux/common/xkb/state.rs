//! XKB state.

use std::os::raw::c_char;
use std::ptr::NonNull;

use smol_str::SmolStr;
#[cfg(x11_platform)]
use x11_dl::xlib_xcb::xcb_connection_t;
use xkbcommon_dl::{
    self as xkb, xkb_keycode_t, xkb_keysym_t, xkb_layout_index_t, xkb_state, xkb_state_component,
};

use crate::platform_impl::common::xkb::keymap::XkbKeymap;
#[cfg(x11_platform)]
use crate::platform_impl::common::xkb::XKBXH;
use crate::platform_impl::common::xkb::{make_string_with, XKBH};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct ResolvedModMasks {
    alt: xkb::xkb_mod_mask_t,
    super_mod: xkb::xkb_mod_mask_t,
    hyper: xkb::xkb_mod_mask_t,
    meta: xkb::xkb_mod_mask_t,
}

impl ResolvedModMasks {
    fn from_keymap(keymap: &XkbKeymap) -> Self {
        Self::from_raw(keymap.as_ptr())
    }

    /// Resolves the masks from a raw `xkb_keymap` pointer, so a test can feed it its own
    /// keymap text without an X server or a compositor.
    fn from_raw(keymap: *mut xkb::xkb_keymap) -> Self {
        let probe = unsafe { (XKBH.xkb_state_new)(keymap) };
        let mask_for = |name: &[u8]| -> Option<xkb::xkb_mod_mask_t> {
            let idx =
                unsafe { (XKBH.xkb_keymap_mod_get_index)(keymap, name.as_ptr() as *const c_char) };
            if idx == xkb::XKB_MOD_INVALID {
                return None;
            }
            if idx < 8 {
                return Some(1u32 << idx);
            }
            if probe.is_null() {
                return None;
            }
            // `xkb_state_update_mask` resolves a virtual modifier's own bit into the real
            // modifiers it is mapped onto, in every released libxkbcommon. Asking the reverse
            // way round, whether the virtual modifier's index is active, only follows the
            // mapping from 1.8. Earlier versions answer 0 for virtual modifiers, `Alt`
            // included, which left `Mods::alt` permanently false there.
            let effective = unsafe {
                (XKBH.xkb_state_update_mask)(probe, 1u32 << idx, 0, 0, 0, 0, 0);
                (XKBH.xkb_state_serialize_mods)(
                    probe,
                    xkb_state_component::XKB_STATE_MODS_EFFECTIVE,
                )
            };
            // Keep only the real modifier bits used to report the key state.
            Some(effective & 0xff)
        };
        let raw_alt = mask_for(b"Alt\0");
        let raw_super = mask_for(b"Super\0");
        let raw_hyper = mask_for(b"Hyper\0");
        let raw_meta = mask_for(b"Meta\0");
        let mod1 = mask_for(xkb::XKB_MOD_NAME_ALT).unwrap_or(0);
        let mod4 = mask_for(xkb::XKB_MOD_NAME_LOGO).unwrap_or(0);
        if !probe.is_null() {
            unsafe { (XKBH.xkb_state_unref)(probe) };
        }
        let alt = match raw_alt {
            Some(m) => m,
            None => {
                if mod1 != 0 && raw_meta == Some(mod1) { 0 } else { mod1 }
            }
        };
        let super_mod = match raw_super {
            Some(m) => m,
            None => {
                if mod4 != 0 && (raw_hyper == Some(mod4) || raw_meta == Some(mod4)) {
                    0
                } else {
                    mod4
                }
            }
        };
        let hyper = raw_hyper.unwrap_or(0) & !super_mod & !alt;
        let meta = raw_meta.unwrap_or(0) & !alt & !super_mod & !hyper;
        Self { alt, super_mod, hyper, meta }
    }

    #[inline]
    fn active(mask: xkb::xkb_mod_mask_t, effective: xkb::xkb_mod_mask_t) -> bool {
        mask != 0 && (effective & mask) == mask
    }
}

#[derive(Debug)]
pub struct XkbState {
    state: NonNull<xkb_state>,
    modifiers: ModifiersState,
    mod_masks: ResolvedModMasks,
}

impl XkbState {
    #[cfg(wayland_platform)]
    pub fn new_wayland(keymap: &XkbKeymap) -> Option<Self> {
        let state = NonNull::new(unsafe { (XKBH.xkb_state_new)(keymap.as_ptr()) })?;
        Some(Self::new_inner(state, keymap))
    }

    #[cfg(x11_platform)]
    pub fn new_x11(xcb: *mut xcb_connection_t, keymap: &XkbKeymap) -> Option<Self> {
        let state = unsafe {
            (XKBXH.xkb_x11_state_new_from_device)(keymap.as_ptr(), xcb, keymap._core_keyboard_id)
        };
        let state = NonNull::new(state)?;
        Some(Self::new_inner(state, keymap))
    }

    fn new_inner(state: NonNull<xkb_state>, keymap: &XkbKeymap) -> Self {
        let modifiers = ModifiersState::default();
        let mod_masks = ResolvedModMasks::from_keymap(keymap);
        let mut this = Self { state, modifiers, mod_masks };
        this.reload_modifiers();
        this
    }

    pub fn get_one_sym_raw(&mut self, keycode: xkb_keycode_t) -> xkb_keysym_t {
        unsafe { (XKBH.xkb_state_key_get_one_sym)(self.state.as_ptr(), keycode) }
    }

    pub fn layout(&mut self, key: xkb_keycode_t) -> xkb_layout_index_t {
        unsafe { (XKBH.xkb_state_key_get_layout)(self.state.as_ptr(), key) }
    }

    #[cfg(x11_platform)]
    pub fn depressed_modifiers(&mut self) -> xkb::xkb_mod_mask_t {
        unsafe {
            (XKBH.xkb_state_serialize_mods)(
                self.state.as_ptr(),
                xkb_state_component::XKB_STATE_MODS_DEPRESSED,
            )
        }
    }

    #[cfg(x11_platform)]
    pub fn latched_modifiers(&mut self) -> xkb::xkb_mod_mask_t {
        unsafe {
            (XKBH.xkb_state_serialize_mods)(
                self.state.as_ptr(),
                xkb_state_component::XKB_STATE_MODS_LATCHED,
            )
        }
    }

    #[cfg(x11_platform)]
    pub fn locked_modifiers(&mut self) -> xkb::xkb_mod_mask_t {
        unsafe {
            (XKBH.xkb_state_serialize_mods)(
                self.state.as_ptr(),
                xkb_state_component::XKB_STATE_MODS_LOCKED,
            )
        }
    }

    pub fn get_utf8_raw(
        &mut self,
        keycode: xkb_keycode_t,
        scratch_buffer: &mut Vec<u8>,
    ) -> Option<SmolStr> {
        make_string_with(scratch_buffer, |ptr, len| unsafe {
            (XKBH.xkb_state_key_get_utf8)(self.state.as_ptr(), keycode, ptr, len)
        })
    }

    pub fn modifiers(&self) -> ModifiersState {
        self.modifiers
    }

    pub fn update_modifiers(
        &mut self,
        mods_depressed: u32,
        mods_latched: u32,
        mods_locked: u32,
        depressed_group: u32,
        latched_group: u32,
        locked_group: u32,
    ) {
        let mask = unsafe {
            (XKBH.xkb_state_update_mask)(
                self.state.as_ptr(),
                mods_depressed,
                mods_latched,
                mods_locked,
                depressed_group,
                latched_group,
                locked_group,
            )
        };

        if mask.contains(xkb_state_component::XKB_STATE_MODS_EFFECTIVE) {
            // Effective value of mods have changed, we need to update our state.
            self.reload_modifiers();
        }
    }

    /// Reload the modifiers.
    fn reload_modifiers(&mut self) {
        let effective = unsafe {
            (XKBH.xkb_state_serialize_mods)(
                self.state.as_ptr(),
                xkb_state_component::XKB_STATE_MODS_EFFECTIVE,
            )
        };
        self.modifiers.ctrl = self.mod_name_is_active(xkb::XKB_MOD_NAME_CTRL);
        self.modifiers.alt = ResolvedModMasks::active(self.mod_masks.alt, effective);
        self.modifiers.shift = self.mod_name_is_active(xkb::XKB_MOD_NAME_SHIFT);
        self.modifiers.caps_lock = self.mod_name_is_active(xkb::XKB_MOD_NAME_CAPS);
        self.modifiers.logo = ResolvedModMasks::active(self.mod_masks.super_mod, effective);
        self.modifiers.hyper = ResolvedModMasks::active(self.mod_masks.hyper, effective);
        self.modifiers.meta = ResolvedModMasks::active(self.mod_masks.meta, effective);
        self.modifiers.num_lock = self.mod_name_is_active(xkb::XKB_MOD_NAME_NUM);
        self.modifiers.scroll_lock = self.mod_name_is_active(b"ScrollLock\0");
        self.modifiers.alt_graph = self
            .mod_name_active_state(b"LevelThree\0")
            .unwrap_or_else(|| self.mod_name_is_active(b"Mod5\0"));
    }

    /// Check if the modifier is active within xkb.
    fn mod_name_is_active(&mut self, name: &[u8]) -> bool {
        self.mod_name_active_state(name).unwrap_or(false)
    }

    /// Check if the modifier is active within xkb, returning `None` if the keymap does not
    /// define `name`.
    fn mod_name_active_state(&mut self, name: &[u8]) -> Option<bool> {
        let active = unsafe {
            (XKBH.xkb_state_mod_name_is_active)(
                self.state.as_ptr(),
                name.as_ptr() as *const c_char,
                xkb_state_component::XKB_STATE_MODS_EFFECTIVE,
            )
        };
        if active < 0 { None } else { Some(active > 0) }
    }
}

impl Drop for XkbState {
    fn drop(&mut self) {
        unsafe {
            (XKBH.xkb_state_unref)(self.state.as_ptr());
        }
    }
}

/// Represents the current state of the keyboard modifiers
///
/// Each field of this struct represents a modifier and is `true` if this modifier is active.
///
/// For some modifiers, this means that the key is currently pressed, others are toggled
/// (like caps lock).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ModifiersState {
    /// The "control" key
    pub ctrl: bool,
    /// The "alt" key
    pub alt: bool,
    /// The "shift" key
    pub shift: bool,
    /// The "Caps lock" key
    pub caps_lock: bool,
    /// The "logo" key
    ///
    /// Also known as the "windows" key on most keyboards
    pub logo: bool,
    /// The "Num lock" key
    pub num_lock: bool,
    /// The "Scroll lock" key
    pub scroll_lock: bool,
    /// The "AltGraph" (`ISO_Level3_Shift` / `LevelThree` / `Mod5`) modifier
    pub alt_graph: bool,
    /// The XKB virtual `Hyper` modifier (`Mod3` or `Mod4` when distinct from `Super`)
    pub hyper: bool,
    /// The XKB virtual `Meta` modifier when mapped to a bit distinct from `Alt` and `Super`
    pub meta: bool,
}

impl From<ModifiersState> for crate::keyboard::ModifiersState {
    fn from(mods: ModifiersState) -> crate::keyboard::ModifiersState {
        let mut to_mods = crate::keyboard::ModifiersState::empty();
        to_mods.set(crate::keyboard::ModifiersState::SHIFT, mods.shift);
        to_mods.set(crate::keyboard::ModifiersState::CONTROL, mods.ctrl);
        to_mods.set(crate::keyboard::ModifiersState::ALT, mods.alt);
        to_mods.set(crate::keyboard::ModifiersState::SUPER, mods.logo);
        to_mods.set(crate::keyboard::ModifiersState::CAPS_LOCK, mods.caps_lock);
        to_mods.set(crate::keyboard::ModifiersState::NUM_LOCK, mods.num_lock);
        to_mods.set(crate::keyboard::ModifiersState::SCROLL_LOCK, mods.scroll_lock);
        to_mods.set(crate::keyboard::ModifiersState::ALT_GRAPH, mods.alt_graph);
        to_mods.set(crate::keyboard::ModifiersState::HYPER, mods.hyper);
        to_mods.set(crate::keyboard::ModifiersState::XKB_META, mods.meta);
        to_mods
    }
}

#[cfg(test)]
mod rex_rune_tests {
    use super::*;

    /// Compiles `text` with the same `libxkbcommon` the window uses.
    fn compile(text: &str) -> *mut xkb::xkb_keymap {
        let ctx = unsafe { (XKBH.xkb_context_new)(xkb::xkb_context_flags::XKB_CONTEXT_NO_FLAGS) };
        assert!(!ctx.is_null(), "xkb context");
        let text = std::ffi::CString::new(text).expect("no interior nul");
        let map = unsafe {
            (XKBH.xkb_keymap_new_from_string)(
                ctx,
                text.as_ptr(),
                xkb::xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
                xkb::xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
            )
        };
        unsafe { (XKBH.xkb_context_unref)(ctx) };
        assert!(!map.is_null(), "keymap compiles");
        map
    }

    /// The `LALT` keycode this file's test keymaps declare.
    const LALT: u32 = 64;
    /// The masks must name the real bits a virtual modifier maps onto, and holding that real
    /// key must then make the modifier active. On libxkbcommon 1.6 the old probe resolved
    /// every virtual modifier to 0, so `Alt` was never reported at all.
    #[test]
    fn resolved_masks_report_a_held_real_key_as_its_virtual_modifier() {
        let keymap = compile(
            "xkb_keymap { \
               xkb_keycodes \"t\" { minimum = 8; maximum = 255; \
                 <LALT> = 64; <LWIN> = 133; <CAPS> = 66; <AD01> = 24; }; \
               xkb_types \"t\" { virtual_modifiers Alt, Super, Hyper, Meta; \
                 type \"ONE_LEVEL\" { modifiers = none; level_name[Level1] = \"Any\"; }; }; \
               xkb_compat \"t\" { virtual_modifiers Alt, Super, Hyper, Meta; \
                 interpret Alt_L+AnyOf(all) { virtualModifier = Alt; action = SetMods(modifiers = modMapMods); }; \
                 interpret Super_L+AnyOf(all) { virtualModifier = Super; action = SetMods(modifiers = modMapMods); }; \
                 interpret Hyper_L+AnyOf(all) { virtualModifier = Hyper; action = SetMods(modifiers = modMapMods); }; }; \
               xkb_symbols \"t\" { key <AD01> { [ q ] }; key <LALT> { [ Alt_L ] }; \
                 key <LWIN> { [ Super_L ] }; key <CAPS> { [ Hyper_L ] }; \
                 modifier_map Mod1 { <LALT> }; modifier_map Mod3 { <CAPS> }; \
                 modifier_map Mod4 { <LWIN> }; }; \
             };",
        );
        let masks = ResolvedModMasks::from_raw(keymap);
        unsafe { (XKBH.xkb_keymap_unref)(keymap) };

        const MOD1: u32 = 1 << 3;
        const MOD3: u32 = 1 << 5;
        const MOD4: u32 = 1 << 6;
        assert_eq!(masks.alt, MOD1, "Alt maps to Mod1");
        assert_eq!(masks.super_mod, MOD4, "Super maps to Mod4");
        assert_eq!(masks.hyper, MOD3, "Hyper maps to Mod3");
        assert_eq!(masks.meta, 0, "Meta is unmapped here");

        // Holding Alt is what the X11 event loop sees, and it must read as Alt.
        assert!(ResolvedModMasks::active(masks.alt, MOD1));
        assert!(!ResolvedModMasks::active(masks.alt, MOD4));
    }

    /// A real key press through the live state must agree with the resolved mask. This is the
    /// regression: the old probe asked for the virtual modifier's own index, which 1.6 never
    /// reports, so `Alt` stayed false while `Alt+Print` still changed the key's symbol.
    #[test]
    fn a_held_alt_key_activates_the_resolved_alt_mask() {
        let keymap = compile(
            "xkb_keymap { \
               xkb_keycodes \"t\" { minimum = 8; maximum = 255; <LALT> = 64; <AD01> = 24; }; \
               xkb_types \"t\" { virtual_modifiers Alt; \
                 type \"ONE_LEVEL\" { modifiers = none; level_name[Level1] = \"Any\"; }; }; \
               xkb_compat \"t\" { virtual_modifiers Alt; \
                 interpret Alt_L+AnyOf(all) { virtualModifier = Alt; action = SetMods(modifiers = modMapMods); }; }; \
               xkb_symbols \"t\" { key <AD01> { [ q ] }; key <LALT> { [ Alt_L ] }; \
                 modifier_map Mod1 { <LALT> }; }; \
             };",
        );
        let masks = ResolvedModMasks::from_raw(keymap);
        let alt_key = LALT;

        let state = unsafe { (XKBH.xkb_state_new)(keymap) };
        assert!(!state.is_null(), "state");
        let none = unsafe {
            (XKBH.xkb_state_serialize_mods)(state, xkb_state_component::XKB_STATE_MODS_EFFECTIVE)
        };
        assert!(!ResolvedModMasks::active(masks.alt, none), "Alt is not held yet");

        unsafe { (XKBH.xkb_state_update_key)(state, alt_key, xkb::xkb_key_direction::XKB_KEY_DOWN) };
        let held = unsafe {
            (XKBH.xkb_state_serialize_mods)(state, xkb_state_component::XKB_STATE_MODS_EFFECTIVE)
        };
        assert!(
            ResolvedModMasks::active(masks.alt, held),
            "holding Alt must activate the resolved Alt mask (effective {held:#x}, mask {:#x})",
            masks.alt
        );

        unsafe { (XKBH.xkb_state_unref)(state) };
        unsafe { (XKBH.xkb_keymap_unref)(keymap) };
    }
}
