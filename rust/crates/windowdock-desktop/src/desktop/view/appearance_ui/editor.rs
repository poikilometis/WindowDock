mod color;

use std::{
    cell::{Cell, RefCell},
    io,
    path::Path,
};

use windowdock_appearance::Color;
use windowdock_l10n::Locale;
use windowdock_profile::{DEFAULT_BACKGROUND, SurfaceStyle, Workspace};
use windows_sys::Win32::Foundation::HWND;

use self::color::edit_color;
use super::super::dialog_widgets::{self as widgets, Dialog, Event, OK};
use crate::desktop::dialogs::{DialogTemplate, pick_local_file};

pub(super) struct Background {
    pub mode: String,
    pub path: String,
    pub color: Color,
}

const CHOICE: u16 = 21;
const PATH: u16 = 22;
const FILE: u16 = 23;
const COLOR: u16 = 24;
const RESET: u16 = 25;
const ERROR: u16 = 26;
const PATH_NOTE: u16 = 27;
const BACKGROUNDS: [(&str, &str); 3] = [
    ("solid", "BackgroundWindow.Color"),
    ("image", "BackgroundWindow.ImageGIF"),
    ("transparent", "BackgroundWindow.Transparent"),
];

pub(super) fn edit_background(
    owner: HWND,
    locale: Locale,
    tab: &Workspace,
) -> io::Result<Option<Background>> {
    let caption = locale.get("BackgroundWindow.TabBackground");
    let mut template = DialogTemplate::new(caption, [465, 163]);
    widgets::label(
        &mut template,
        [10, 9, 133, 16],
        locale.get("BackgroundWindow.BackgroundType"),
    );
    widgets::combo(&mut template, CHOICE, [150, 6, 304, 90]);
    widgets::button(
        &mut template,
        COLOR,
        [10, 31, 170, 17],
        locale.get("BackgroundWindow.Color"),
    );
    widgets::button(
        &mut template,
        RESET,
        [188, 31, 88, 17],
        locale.get("Surface.Reset"),
    );
    widgets::input(&mut template, PATH, [10, 58, 350, 16]);
    widgets::button(
        &mut template,
        FILE,
        [367, 58, 87, 16],
        locale.get("BackgroundWindow.Browse"),
    );
    template.item(0x82, PATH_NOTE, [10, 79, 444, 22], 0, "");
    template.item(0x82, ERROR, [10, 105, 444, 22], 0, "");
    widgets::footer(
        &mut template,
        locale,
        136,
        locale.get("BackgroundWindow.Save"),
    );
    let color = Cell::new(Color(tab.background_color as u32));
    let result = RefCell::new(None);
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            let selected = BACKGROUNDS
                .iter()
                .position(|(mode, _)| *mode == tab.background_mode)
                .unwrap_or(0);
            dialog.options(
                CHOICE,
                BACKGROUNDS.map(|(_, key)| locale.get(key)),
                selected,
            );
            dialog.edit(PATH, &tab.background_path, 32_767);
            update_background(dialog, locale, color.get());
        }
        Event::Command { id: CHOICE, .. } => update_background(dialog, locale, color.get()),
        Event::Command { id: RESET, .. } => {
            color.set(Color(DEFAULT_BACKGROUND as u32));
            update_background(dialog, locale, color.get());
        }
        Event::Command { id: COLOR, .. } => {
            select_color(dialog, locale, caption, &color, COLOR);
            update_background(dialog, locale, color.get());
        }
        Event::Command { id: FILE, .. } => match pick_local_file(
            dialog.hwnd(),
            caption,
            locale.get("BackgroundWindow.ImagesAndGIFs"),
            "*.png;*.jpg;*.jpeg;*.gif;*.webp;*.bmp",
            None,
        ) {
            Ok(Some(file)) => dialog.set_text(PATH, &file.to_string_lossy()),
            Ok(None) => {}
            Err(error) => dialog.set_text(ERROR, &error.to_string()),
        },
        Event::Command { id: OK, .. } => {
            let mode = BACKGROUNDS[dialog
                .choice(CHOICE)
                .unwrap_or(0)
                .min(BACKGROUNDS.len() - 1)]
            .0;
            let path = dialog.text(PATH, 32_767).trim().to_owned();
            if mode == "image" && !Path::new(&path).is_file() {
                dialog.set_text(
                    ERROR,
                    locale.get("BackgroundWindow.TheSelectedFileWasNotFound"),
                );
                return;
            }
            result.replace(Some(Background {
                mode: mode.to_owned(),
                path,
                color: color.get(),
            }));
            dialog.done();
        }
        _ => {}
    })?;
    Ok(result.into_inner())
}

fn update_background(dialog: Dialog, locale: Locale, color: Color) {
    let selection = dialog.choice(CHOICE).unwrap_or(0);
    dialog.enable(COLOR, selection == 0);
    dialog.enable(RESET, selection == 0);
    dialog.enable(PATH, selection == 1);
    dialog.enable(FILE, selection == 1);
    dialog.set_text(
        COLOR,
        &color_caption(locale.get("BackgroundWindow.Color"), color),
    );
    dialog.set_text(
        PATH_NOTE,
        match selection {
            1 => locale.get("BackgroundWindow.ImagesAndAnimatedGIFsUpToMB"),
            2 => locale.get("BackgroundWindow.TheDesktopShowsThroughEmptyTabSpace"),
            _ => "",
        },
    );
    dialog.set_text(ERROR, "");
}

fn color_caption(label: &str, color: Color) -> String {
    format!("{label} · {}", color.hex())
}

fn select_color(dialog: Dialog, locale: Locale, title: &str, current: &Cell<Color>, field: u16) {
    match edit_color(dialog.hwnd(), locale, title, current.get()) {
        Ok(Some(color)) => {
            current.set(color);
            dialog.set_text(field, &color_caption(title, color));
        }
        Ok(None) => {}
        Err(error) => dialog.set_text(ERROR, &error.to_string()),
    }
}

const START: u16 = 31;
const END: u16 = 32;
const OWN_ALPHA: u16 = 33;
const ALPHA: u16 = 34;
const OWN_TITLE: u16 = 35;
const TITLE: u16 = 36;

#[derive(Clone, Copy)]
pub(super) struct SurfaceEditor<'a> {
    pub title: &'a str,
    pub current: Option<&'a SurfaceStyle>,
    pub inherited: Option<&'a SurfaceStyle>,
    pub scoped: bool,
    pub opacity: Option<i32>,
    pub titles: bool,
    pub fallback: [Color; 3],
}

const FILLS: [(Option<&str>, &str); 5] = [
    (None, "Surface.Inherit"),
    (Some("theme"), "Surface.FromTheme"),
    (Some("solid"), "BackgroundWindow.Color"),
    (Some("gradient"), "Surface.StaticGradient"),
    (Some("flow"), "Surface.FlowGradient"),
];

pub(super) fn edit_surface(
    owner: HWND,
    locale: Locale,
    editor: SurfaceEditor<'_>,
) -> io::Result<Option<Option<SurfaceStyle>>> {
    let mut template = DialogTemplate::new(editor.title, [465, 174]);
    widgets::combo(&mut template, CHOICE, [10, 10, 444, 90]);
    widgets::button(
        &mut template,
        START,
        [10, 33, 212, 19],
        locale.get("Surface.StartColor"),
    );
    widgets::button(
        &mut template,
        END,
        [232, 33, 222, 19],
        locale.get("Surface.EndColor"),
    );
    if editor.opacity.is_some() {
        widgets::check(
            &mut template,
            OWN_ALPHA,
            [10, 63, 209, 15],
            locale.get("Surface.CustomOpacity"),
        );
        widgets::input(&mut template, ALPHA, [220, 62, 58, 16]);
        widgets::label(&mut template, [284, 63, 25, 16], "%");
    } else if editor.titles {
        widgets::label(
            &mut template,
            [10, 63, 444, 18],
            locale.get("Surface.NativeOpacityUnsupported"),
        );
    }
    if editor.titles {
        widgets::check(
            &mut template,
            OWN_TITLE,
            [10, 85, 209, 15],
            locale.get("Surface.TitleColor"),
        );
        widgets::button(
            &mut template,
            TITLE,
            [220, 83, 234, 19],
            locale.get("Surface.TitleColor"),
        );
    }
    widgets::button(
        &mut template,
        RESET,
        [10, 145, 105, 16],
        locale.get("Surface.Reset"),
    );
    template.item(0x82, ERROR, [10, 112, 444, 28], 0, "");
    widgets::footer(
        &mut template,
        locale,
        145,
        locale.get("BackgroundWindow.Save"),
    );

    let effective = SurfaceStyle::effective(editor.inherited, editor.current);
    let defaults = editor.fallback;
    let start = Cell::new(effective.start_color.map_or(defaults[0], Color));
    let end = Cell::new(effective.end_color.map_or(defaults[1], Color));
    let title = Cell::new(effective.title_color.map_or(defaults[2], Color));
    let result = RefCell::new(None);

    let fills = if editor.scoped {
        &FILLS[..]
    } else {
        &FILLS[1..]
    };
    let update = |dialog: Dialog| {
        let fill = dialog
            .choice(CHOICE)
            .and_then(|index| fills.get(index))
            .and_then(|(id, _)| *id);
        dialog.enable(START, matches!(fill, Some("solid" | "gradient" | "flow")));
        dialog.enable(END, matches!(fill, Some("gradient" | "flow")));
        if editor.opacity.is_some() {
            dialog.enable(ALPHA, dialog.checked(OWN_ALPHA));
        }
        if editor.titles {
            dialog.enable(TITLE, dialog.checked(OWN_TITLE));
        }
        for (field, key, color) in [
            (START, "Surface.StartColor", start.get()),
            (END, "Surface.EndColor", end.get()),
            (TITLE, "Surface.TitleColor", title.get()),
        ] {
            dialog.set_text(field, &color_caption(locale.get(key), color));
        }
    };
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            let current = editor.current.and_then(|style| style.fill.as_deref());
            let choice = fills.iter().position(|(id, _)| *id == current).unwrap_or(0);
            dialog.options(CHOICE, fills.iter().map(|(_, key)| locale.get(key)), choice);
            if let Some(minimum) = editor.opacity {
                dialog.check(
                    OWN_ALPHA,
                    editor.current.is_some_and(|style| style.opacity.is_some()),
                );
                dialog.edit(ALPHA, &effective.opacity_percent(minimum).to_string(), 3);
            }
            if editor.titles {
                dialog.check(
                    OWN_TITLE,
                    editor
                        .current
                        .is_some_and(|style| style.title_color.is_some()),
                );
            }
            update(dialog);
        }
        Event::Command {
            id: CHOICE | OWN_ALPHA | OWN_TITLE,
            ..
        } => update(dialog),
        Event::Command { id: START, .. } => select_color(
            dialog,
            locale,
            locale.get("Surface.StartColor"),
            &start,
            START,
        ),
        Event::Command { id: END, .. } => {
            select_color(dialog, locale, locale.get("Surface.EndColor"), &end, END)
        }
        Event::Command { id: TITLE, .. } => select_color(
            dialog,
            locale,
            locale.get("Surface.TitleColor"),
            &title,
            TITLE,
        ),
        Event::Command { id: RESET, .. } => {
            result.replace(Some(None));
            dialog.done();
        }
        Event::Command { id: OK, .. } => {
            let fill = dialog
                .choice(CHOICE)
                .and_then(|index| fills.get(index))
                .and_then(|(id, _)| *id);
            let opacity = if let Some(minimum) = editor.opacity
                && dialog.checked(OWN_ALPHA)
            {
                let Some(value) = dialog
                    .text(ALPHA, 3)
                    .trim()
                    .parse::<i32>()
                    .ok()
                    .filter(|value| (minimum..=100).contains(value))
                else {
                    dialog.set_text(
                        ERROR,
                        &format!("{} · {minimum}–100%", locale.get("ColorPickerView.Opacity")),
                    );
                    dialog.focus(ALPHA);
                    return;
                };
                Some(value)
            } else {
                editor
                    .current
                    .and_then(|style| style.opacity)
                    .filter(|_| editor.opacity.is_none() && editor.titles)
            };
            let title_color = (editor.titles && dialog.checked(OWN_TITLE)).then(|| title.get().0);
            let style = SurfaceStyle {
                fill: fill.map(str::to_owned),
                start_color: matches!(fill, Some("solid" | "gradient" | "flow"))
                    .then(|| start.get().0),
                end_color: matches!(fill, Some("gradient" | "flow")).then(|| end.get().0),
                opacity,
                title_color,
                extra: editor
                    .current
                    .map(|style| style.extra.clone())
                    .unwrap_or_default(),
            };
            let any = style.fill.is_some()
                || style.opacity.is_some()
                || style.title_color.is_some()
                || !style.extra.is_empty();
            result.replace(Some(any.then_some(style)));
            dialog.done();
        }
        _ => {}
    })?;
    Ok(result.into_inner())
}
