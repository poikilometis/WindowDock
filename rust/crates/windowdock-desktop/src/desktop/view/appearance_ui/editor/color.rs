use std::{cell::Cell, io, ptr::null_mut};

use windowdock_appearance::Color;
use windowdock_l10n::Locale;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::Controls::Dialogs::{
        CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW, CommDlgExtendedError,
    },
};

use crate::desktop::{
    appearance::colorref,
    dialogs::DialogTemplate,
    view::dialog_widgets::{self as widgets, Dialog, Event, OK},
};

const MODEL: u16 = 40;
const FIRST: u16 = 41;
const OPACITY: u16 = 44;
const BROWSE: u16 = 45;
const LABEL: u16 = 46;
const ERROR: u16 = 49;

pub(super) fn edit_color(
    owner: HWND,
    locale: Locale,
    title: &str,
    initial: Color,
) -> io::Result<Option<Color>> {
    let mut template = DialogTemplate::new(title, [465, 141]);
    widgets::label(
        &mut template,
        [10, 10, 178, 15],
        locale.get("ColorPickerView.ColorModel"),
    );
    widgets::combo(&mut template, MODEL, [195, 8, 259, 75]);
    for index in 0..3 {
        let x = 10 + index * 151;
        template.item(0x82, LABEL + index, [x, 32, 139, 12], 0, "");
        widgets::input(&mut template, FIRST + index, [x, 47, 139, 16]);
    }
    widgets::label(
        &mut template,
        [10, 74, 145, 15],
        locale.get("ColorPickerView.Opacity"),
    );
    widgets::input(&mut template, OPACITY, [159, 72, 53, 16]);
    widgets::label(&mut template, [222, 74, 37, 15], "%");
    widgets::button(
        &mut template,
        BROWSE,
        [287, 72, 167, 16],
        locale.get("ColorPickerView.SaturationAndBrightness"),
    );
    template.item(0x82, ERROR, [10, 94, 444, 18], 0, "");
    widgets::footer(
        &mut template,
        locale,
        116,
        locale.get("BackgroundWindow.Save"),
    );
    let active = Cell::new(0);
    let working = Cell::new(initial);
    let saved = Cell::new(None);
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            dialog.options(MODEL, ["HEX", "RGB", "HSV"], 0);
            fill_fields(dialog, locale, 0, initial);
        }
        Event::Command { id: MODEL, .. } => {
            let model = dialog.choice(MODEL).unwrap_or(0).min(2);
            if model != active.get() {
                if let Some(color) = read_fields(dialog, active.get(), working.get()) {
                    working.set(color);
                }
                active.set(model);
                fill_fields(dialog, locale, model, working.get());
            }
        }
        Event::Command { id: BROWSE, .. } => {
            let current = read_fields(dialog, active.get(), working.get()).unwrap_or(working.get());
            match native_picker(dialog.hwnd(), current) {
                Ok(Some(color)) => {
                    working.set(color);
                    fill_fields(dialog, locale, active.get(), color);
                }
                Ok(None) => {}
                Err(error) => dialog.set_text(ERROR, &error.to_string()),
            }
        }
        Event::Command { id: OK, .. } => {
            if let Some(color) = read_fields(dialog, active.get(), working.get()) {
                saved.set(Some(color));
                dialog.done();
            } else {
                let error = if active.get() == 0 {
                    locale
                        .get("ColorPickerView.HEXEnterRGBDigitsOrARGBDigits")
                        .to_owned()
                } else {
                    format!(
                        "{} · {}",
                        locale.get("ColorPickerView.ColorModel"),
                        if active.get() == 1 {
                            "0–255"
                        } else {
                            "0–360°, 0–100%"
                        }
                    )
                };
                dialog.set_text(ERROR, &error);
            }
        }
        _ => {}
    })?;
    Ok(saved.get())
}

fn fill_fields(dialog: Dialog, locale: Locale, model: usize, color: Color) {
    let [red, green, blue, alpha] = color.components();
    let [hue, saturation, value] = color.hsv();
    let (labels, values) = match model {
        1 => (
            ["R", "G", "B"],
            [red.to_string(), green.to_string(), blue.to_string()],
        ),
        2 => (
            ["H °", "S %", "V %"],
            [hue.to_string(), saturation.to_string(), value.to_string()],
        ),
        _ => (
            [locale.get("ColorPickerView.HEXColor"), "", ""],
            [color.hex(), String::new(), String::new()],
        ),
    };
    for (index, (label, value)) in labels.into_iter().zip(values).enumerate() {
        dialog.set_text(LABEL + index as u16, label);
        dialog.edit(FIRST + index as u16, &value, if model == 0 { 9 } else { 3 });
        dialog.enable(FIRST + index as u16, model != 0 || index == 0);
    }
    dialog.edit(OPACITY, &percent(alpha).to_string(), 3);
    dialog.set_text(ERROR, "");
}

fn percent(alpha: u8) -> u16 {
    (u16::from(alpha) * 100 + 127) / 255
}

fn read_fields(dialog: Dialog, model: usize, seed: Color) -> Option<Color> {
    let field = |id| dialog.text(id, 9);
    let number = |id| field(id).trim().parse::<u16>().ok();
    let alpha = number(OPACITY)?;
    if alpha > 100 {
        return None;
    }
    let hex = field(FIRST);
    let color = match model {
        1 => Color::rgb(
            number(FIRST)?.try_into().ok()?,
            number(FIRST + 1)?.try_into().ok()?,
            number(FIRST + 2)?.try_into().ok()?,
        ),
        2 => {
            let inputs = [number(FIRST)?, number(FIRST + 1)?, number(FIRST + 2)?];
            if inputs[0] > 360 || inputs[1] > 100 || inputs[2] > 100 {
                return None;
            }
            if inputs == seed.hsv() {
                seed
            } else {
                Color::from_hsv(inputs[0], inputs[1] as u8, inputs[2] as u8, 255)
            }
        }
        _ => Color::parse(&hex)?,
    };
    let original = seed.components()[3];
    let selected_alpha = if percent(original) == alpha {
        if model == 0 && hex.trim().trim_start_matches('#').len() == 8 {
            color.components()[3]
        } else {
            original
        }
    } else {
        ((alpha * 255 + 50) / 100) as u8
    };
    Some(Color(
        (color.0 & 0x00ff_ffff) | (u32::from(selected_alpha) << 24),
    ))
}

fn native_picker(owner: HWND, color: Color) -> io::Result<Option<Color>> {
    let mut swatches = [
        0x00ff_bc8b,
        0x00e9_cd42,
        0x00f8_9c4b,
        0x00fb_6991,
        0x00b8_80de,
        0x0045_8ded,
        0x00b5_d67b,
        0x00af_ede1,
        0x00f5_f4f4,
        0x00ba_abaa,
        0x004a_4140,
        0x001d_1918,
        0x0080_8080,
        0x00ff_ffff,
        0,
        colorref(color),
    ];
    let mut picker = CHOOSECOLORW {
        lStructSize: size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner,
        rgbResult: colorref(color),
        lpCustColors: swatches.as_mut_ptr(),
        Flags: CC_FULLOPEN | CC_RGBINIT,
        hInstance: null_mut(),
        ..CHOOSECOLORW::default()
    };
    // SAFETY: The native picker blocks until the input struct and palette are no longer in use.
    unsafe {
        if ChooseColorW(&mut picker) != 0 {
            let [r, g, b, _] = picker.rgbResult.to_le_bytes();
            return Ok(Some(Color(u32::from_be_bytes([
                color.components()[3],
                r,
                g,
                b,
            ]))));
        }
        let error = CommDlgExtendedError();
        if error == 0 {
            Ok(None)
        } else {
            Err(io::Error::other(format!(
                "Color picker failed ({error:#x})."
            )))
        }
    }
}
