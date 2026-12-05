use super::{checked, response};
use std::{collections::HashMap, io};
use windowdock_platform::Hotkey;
use x11rb::{
    connection::Connection,
    protocol::xproto::{ConnectionExt as _, GrabMode, KeyPressEvent, ModMask, Window as Xid},
    rust_connection::RustConnection,
};

const ALT: &[u32] = &[0xffe9, 0xffea];
const SUPER: &[u32] = &[0xffeb, 0xffec];
const LOCKS: &[u32] = &[0xff14, 0xff7f, 0xffe5, 0xffe6];

#[derive(Default)]
pub(super) struct Shortcuts {
    bindings: HashMap<u32, Binding>,
    pending: Vec<u32>,
}

struct Binding {
    key: u8,
    variants: Vec<u16>,
}

impl Shortcuts {
    pub(super) fn register(
        &mut self,
        conn: &RustConnection,
        root: Xid,
        hotkey: Hotkey,
    ) -> io::Result<()> {
        if self.bindings.contains_key(&hotkey.id) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "The hotkey ID is already registered.",
            ));
        }
        let binding = Binding::from_keymap(conn, hotkey)?;
        if self.bindings.values().any(|old| {
            old.key == binding.key
                && old
                    .variants
                    .iter()
                    .any(|mask| binding.variants.contains(mask))
        }) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "This X11 hotkey is already registered.",
            ));
        }
        let mut grabbed = Vec::new();
        for mask in &binding.variants {
            let result = checked(conn.grab_key(
                false,
                root,
                ModMask::from(*mask),
                binding.key,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            ));
            if let Err(error) = result {
                for mask in grabbed {
                    let _ = checked(conn.ungrab_key(binding.key, root, ModMask::from(mask)));
                }
                return Err(error);
            }
            grabbed.push(*mask);
        }
        self.bindings.insert(hotkey.id, binding);
        Ok(())
    }

    pub(super) fn unregister(
        &mut self,
        conn: &RustConnection,
        root: Xid,
        id: u32,
    ) -> io::Result<()> {
        if let Some(binding) = self.bindings.get(&id) {
            for mask in &binding.variants {
                checked(conn.ungrab_key(binding.key, root, ModMask::from(*mask)))?;
            }
            self.bindings.remove(&id);
        }
        self.pending.retain(|pending| *pending != id);
        Ok(())
    }

    pub(super) fn handle(&mut self, event: KeyPressEvent) {
        if event.response_type & 0x80 != 0 {
            return;
        }
        let mask = u16::from(event.state) & 0xff;
        if let Some((id, _)) = self
            .bindings
            .iter()
            .find(|(_, binding)| binding.key == event.detail && binding.variants.contains(&mask))
            && !self.pending.contains(id)
        {
            self.pending.push(*id);
        }
    }

    pub(super) fn drain(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.pending)
    }
}

impl Binding {
    fn from_keymap(conn: &RustConnection, hotkey: Hotkey) -> io::Result<Self> {
        if !hotkey.key.is_ascii_alphanumeric() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "X11 hotkeys support Latin letters and digits.",
            ));
        }
        let min = conn.setup().min_keycode;
        let max = conn.setup().max_keycode;
        let length = max
            .checked_sub(min)
            .and_then(|length| length.checked_add(1))
            .ok_or_else(|| io::Error::other("Invalid X11 keyboard map."))?;
        let mapping = response(conn.get_keyboard_mapping(min, length))?;
        let per_key = usize::from(mapping.keysyms_per_keycode);
        if per_key == 0 {
            return Err(io::Error::other("The X11 keyboard map has no keysyms."));
        }
        let symbols = |code: u8| {
            let offset = usize::from(code.checked_sub(min)?) * per_key;
            mapping.keysyms.get(offset..offset + per_key)
        };
        let key = (min..=max)
            .find(|code| {
                symbols(*code).is_some_and(|group| {
                    group.first() == Some(&u32::from(hotkey.key.to_ascii_lowercase()))
                })
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "The requested hotkey has no X11 keycode.",
                )
            })?;

        let modifiers = response(conn.get_modifier_mapping())?;
        let per_modifier = modifiers.keycodes.len() / 8;
        let modifier_for = |expected: &[u32]| {
            if per_modifier == 0 {
                return 0;
            }
            modifiers
                .keycodes
                .chunks_exact(per_modifier)
                .enumerate()
                .filter(|(_, keycodes)| {
                    keycodes.iter().any(|code| {
                        symbols(*code).is_some_and(|group| {
                            group.iter().any(|symbol| expected.contains(symbol))
                        })
                    })
                })
                .fold(0_u16, |mask, (index, _)| mask | (1 << index))
        };

        let mut mask = (u16::from(ModMask::CONTROL) * u16::from(hotkey.control))
            | (u16::from(ModMask::SHIFT) * u16::from(hotkey.shift));
        for (required, expected) in [(hotkey.alt, ALT), (hotkey.super_key, SUPER)] {
            if required {
                let found = modifier_for(expected);
                if found == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "The requested modifier has no X11 mapping.",
                    ));
                }
                mask |= 1 << found.trailing_zeros();
            }
        }
        if mask == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Use at least one modifier for an X11 global hotkey.",
            ));
        }
        let ignored = modifier_for(LOCKS) & !mask;
        let mut variants = vec![mask];
        for bit in (0..8)
            .map(|index| 1 << index)
            .filter(|bit| ignored & bit != 0)
        {
            let length = variants.len();
            for index in 0..length {
                variants.push(variants[index] | bit);
            }
        }
        Ok(Self { key, variants })
    }
}
