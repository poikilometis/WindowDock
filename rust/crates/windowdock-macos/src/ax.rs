use std::{io, ptr::NonNull};

use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXIsProcessTrusted, AXIsProcessTrustedWithOptions,
    AXUIElement, AXValue, AXValueType, kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType, CGPoint, CGSize, ConcreteType,
    kCFBooleanFalse, kCFBooleanTrue,
};
use windowdock_platform::Rect;

type ElementRef = CFRetained<AXUIElement>;

const AX_TIMEOUT_SECONDS: f32 = 0.2;
const FRAME_TOLERANCE: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    pub(crate) origin: CGPoint,
    pub(crate) size: CGSize,
}

impl Frame {
    pub(crate) fn from_rect(rect: Rect) -> io::Result<Self> {
        if rect.width == 0 || rect.height == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "The requested window must have a positive width and height.",
            ));
        }
        Ok(Self {
            origin: CGPoint::new(f64::from(rect.x), f64::from(rect.y)),
            size: CGSize::new(f64::from(rect.width), f64::from(rect.height)),
        })
    }

    pub(crate) fn rect(self) -> io::Result<Rect> {
        fn coordinate(value: f64) -> Option<i32> {
            let value = value.round();
            (f64::from(i32::MIN)..=f64::from(i32::MAX))
                .contains(&value)
                .then_some(value as i32)
        }

        fn dimension(value: f64) -> Option<u32> {
            let value = value.round();
            (1.0..=f64::from(u32::MAX))
                .contains(&value)
                .then_some(value as u32)
        }

        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "macOS returned invalid window bounds.",
            )
        };
        Ok(Rect {
            x: coordinate(self.origin.x).ok_or_else(invalid)?,
            y: coordinate(self.origin.y).ok_or_else(invalid)?,
            width: dimension(self.size.width).ok_or_else(invalid)?,
            height: dimension(self.size.height).ok_or_else(invalid)?,
        })
    }

    fn same_position(self, other: Self) -> bool {
        (self.origin.x - other.origin.x).abs() <= FRAME_TOLERANCE
            && (self.origin.y - other.origin.y).abs() <= FRAME_TOLERANCE
    }

    fn same_size(self, other: Self) -> bool {
        (self.size.width - other.size.width).abs() <= FRAME_TOLERANCE
            && (self.size.height - other.size.height).abs() <= FRAME_TOLERANCE
    }

    pub(crate) fn matches(self, other: Self) -> bool {
        self.same_position(other) && self.same_size(other)
    }
}

pub(crate) struct Metadata {
    pub(crate) frame: Frame,
    pub(crate) title: String,
    pub(crate) minimized: bool,
}

pub(crate) struct Accessibility {
    windows: CFRetained<CFString>,
    focused_window: CFRetained<CFString>,
    position: CFRetained<CFString>,
    size: CFRetained<CFString>,
    minimized: CFRetained<CFString>,
    fullscreen: CFRetained<CFString>,
    main: CFRetained<CFString>,
    raise: CFRetained<CFString>,
    window_role: CFRetained<CFString>,
    metadata: CFRetained<CFArray<CFString>>,
    frame: CFRetained<CFArray<CFString>>,
}

impl Accessibility {
    pub(crate) fn new() -> Self {
        let role = CFString::from_str("AXRole");
        let title = CFString::from_str("AXTitle");
        let position = CFString::from_str("AXPosition");
        let size = CFString::from_str("AXSize");
        let minimized = CFString::from_str("AXMinimized");
        Self {
            metadata: CFArray::from_objects(&[&role, &title, &position, &size, &minimized]),
            frame: CFArray::from_objects(&[&position, &size]),
            windows: CFString::from_str("AXWindows"),
            focused_window: CFString::from_str("AXFocusedWindow"),
            position,
            size,
            minimized,
            fullscreen: CFString::from_str("AXFullScreen"),
            main: CFString::from_str("AXMain"),
            raise: CFString::from_str("AXRaise"),
            window_role: CFString::from_str("AXWindow"),
        }
    }

    pub(crate) fn windows(&self, application: &AXUIElement) -> io::Result<Vec<ElementRef>> {
        let Some(array) = attribute::<CFArray>(application, &self.windows)? else {
            return Ok(Vec::new());
        };
        cf_objects(&array)
            .iter()
            .map(|value| {
                value.downcast::<AXUIElement>().map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "macOS returned an invalid accessibility window.",
                    )
                })
            })
            .collect()
    }

    pub(crate) fn focused(&self, application: &AXUIElement) -> io::Result<Option<ElementRef>> {
        attribute(application, &self.focused_window)
    }

    pub(crate) fn metadata(&self, window: &AXUIElement) -> io::Result<Option<Metadata>> {
        let values = attributes(window, &self.metadata)?;
        if values[0].downcast_ref::<CFString>() != Some(&*self.window_role) {
            return Ok(None);
        }
        let title = values[1]
            .downcast_ref::<CFString>()
            .filter(|value| value.length() <= 4096)
            .map(ToString::to_string)
            .unwrap_or_default();
        let frame = frame_values(&values[2], &values[3])?;
        Ok(Some(Metadata {
            frame,
            title,
            minimized: values[4]
                .downcast_ref::<CFBoolean>()
                .is_some_and(CFBoolean::value),
        }))
    }

    pub(crate) fn frame(&self, window: &AXUIElement) -> io::Result<Frame> {
        let values = attributes(window, &self.frame)?;
        frame_values(&values[0], &values[1])
    }

    pub(crate) fn is_minimized(&self, window: &AXUIElement) -> io::Result<bool> {
        boolean(window, &self.minimized)
    }

    pub(crate) fn is_fullscreen(&self, window: &AXUIElement) -> io::Result<bool> {
        boolean(window, &self.fullscreen)
    }

    pub(crate) fn set_minimized(&self, window: &AXUIElement, minimized: bool) -> io::Result<()> {
        self.set_boolean(window, &self.minimized, minimized)
    }

    pub(crate) fn set_main(&self, window: &AXUIElement) -> io::Result<()> {
        self.set_boolean(window, &self.main, true)
    }

    pub(crate) fn raise(&self, window: &AXUIElement) -> io::Result<()> {
        // SAFETY: the retained AX element is valid to pass to the API, which reports stale
        // remote elements as AXError. The action is the documented AXRaise string.
        check(
            unsafe { window.perform_action(&self.raise) },
            "raise a window",
        )
    }

    // AXPosition and AXSize are independent requests. The caller retains the original
    // frame until the requests and the resulting geometry have been verified.
    pub(crate) fn place(
        &self,
        window: &AXUIElement,
        current: Frame,
        target: Frame,
    ) -> io::Result<()> {
        let move_window = current.origin != target.origin;
        let resize = current.size != target.size;
        if !move_window && !resize {
            return Ok(());
        }
        if move_window {
            require_settable(window, &self.position)?;
        }
        if resize {
            require_settable(window, &self.size)?;
            set_size(window, &self.size, target.size)?;
        }
        if move_window {
            let position = target.origin;
            // SAFETY: the CGPoint value matches AXValueType::CGPoint and is copied during the call.
            let value =
                unsafe { AXValue::new(AXValueType::CGPoint, NonNull::from(&position).cast()) }
                    .ok_or_else(invalid_geometry)?;
            set_value(window, &self.position, &value)?;
        }

        let actual = self.frame(window)?;
        if resize && move_window && actual.same_position(target) && !actual.same_size(target) {
            // Moving across displays may change the window's size or its active constraints.
            set_size(window, &self.size, target.size)?;
        } else if actual.matches(target) {
            return Ok(());
        }

        if self.frame(window)?.matches(target) {
            Ok(())
        } else {
            Err(io::Error::other(
                "The application constrained the requested window bounds.",
            ))
        }
    }

    fn set_boolean(&self, element: &AXUIElement, name: &CFString, value: bool) -> io::Result<()> {
        require_settable(element, name)?;
        // SAFETY: the Core Foundation boolean objects are process-lifetime constants.
        let value = unsafe {
            if value {
                kCFBooleanTrue
            } else {
                kCFBooleanFalse
            }
        }
        .ok_or_else(|| io::Error::other("The macOS boolean value is unavailable."))?;
        set_value(element, name, value)
    }
}

pub(crate) fn trusted() -> bool {
    // SAFETY: this parameterless query reads the current process's trust and has no callbacks.
    unsafe { AXIsProcessTrusted() }
}

pub(crate) fn prompt_for_permission() -> io::Result<()> {
    // SAFETY: both imported constants have a process-lifetime allocation.
    let (key, value) = unsafe { (kAXTrustedCheckOptionPrompt, kCFBooleanTrue) };
    let value =
        value.ok_or_else(|| io::Error::other("The macOS permission option is unavailable."))?;
    let options = CFDictionary::from_slices(&[key], &[value]);
    // SAFETY: options is a retained dictionary with the documented CFString to CFBoolean entry.
    // The app calls this only in response to an explicit permission request.
    unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) };
    Ok(())
}

pub(crate) fn application_element(pid: i32) -> io::Result<ElementRef> {
    // SAFETY: the PID is a validated, positive NSRunningApplication process identifier.
    let application = unsafe { AXUIElement::new_application(pid) };
    set_timeout(&application)?;
    Ok(application)
}

pub(crate) fn set_timeout(element: &AXUIElement) -> io::Result<()> {
    // SAFETY: the retained element is live on this thread and the timeout is finite and positive.
    check(
        unsafe { element.set_messaging_timeout(AX_TIMEOUT_SECONDS) },
        "set the window response timeout",
    )
}

pub(crate) fn pid(element: &AXUIElement) -> io::Result<i32> {
    let mut pid = 0;
    // SAFETY: pid points to initialized, writable storage of the documented pid_t type.
    let result = unsafe { element.pid(NonNull::from(&mut pid)) };
    check(result, "read the window owner")?;
    Ok(pid)
}

pub(crate) fn permission_denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Allow WindowDock under System Settings > Privacy & Security > Accessibility.",
    )
}

fn check(result: AXError, operation: &str) -> io::Result<()> {
    let kind = match result {
        AXError::Success => return Ok(()),
        AXError::APIDisabled => return Err(permission_denied()),
        AXError::InvalidUIElement | AXError::NoValue => io::ErrorKind::NotFound,
        AXError::CannotComplete => io::ErrorKind::TimedOut,
        AXError::AttributeUnsupported | AXError::ActionUnsupported | AXError::NotImplemented => {
            io::ErrorKind::Unsupported
        }
        AXError::IllegalArgument => io::ErrorKind::InvalidInput,
        _ => io::ErrorKind::Other,
    };
    Err(io::Error::new(
        kind,
        format!("macOS could not {operation} ({result:?})."),
    ))
}

fn cf_objects(array: &CFArray) -> &CFArray<CFType> {
    // SAFETY: arrays received from AX contain retained Core Foundation objects. The concrete
    // type of each element is checked with downcast before reading any typed value.
    unsafe { array.cast_unchecked::<CFType>() }
}

fn attribute<T: ConcreteType>(
    element: &AXUIElement,
    name: &CFString,
) -> io::Result<Option<CFRetained<T>>> {
    let mut value = std::ptr::null();
    // SAFETY: AX may write one CFType pointer into the supplied writable out-parameter.
    let result = unsafe { element.copy_attribute_value(name, NonNull::from(&mut value)) };
    if matches!(result, AXError::NoValue | AXError::AttributeUnsupported) {
        return Ok(None);
    }
    check(result, "read the window attribute")?;
    let Some(value) = NonNull::new(value.cast_mut()) else {
        return Ok(None);
    };
    // SAFETY: AXUIElementCopyAttributeValue transfers a retained reference on success.
    let value = unsafe { CFRetained::from_raw(value) };
    value.downcast().map(Some).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "macOS returned an unexpected window attribute type.",
        )
    })
}

fn attributes(
    element: &AXUIElement,
    names: &CFArray<CFString>,
) -> io::Result<Vec<CFRetained<CFType>>> {
    let mut array = std::ptr::null();
    // SAFETY: names contains CFStrings and array is writable storage for the returned CFArray.
    let result = unsafe {
        element.copy_multiple_attribute_values(
            names.as_opaque(),
            AXCopyMultipleAttributeOptions::empty(),
            NonNull::from(&mut array),
        )
    };
    check(result, "read the window information")?;
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "macOS returned invalid window information.",
        )
    };
    let array = NonNull::new(array.cast_mut()).ok_or_else(invalid)?;
    // SAFETY: AXUIElementCopyMultipleAttributeValues transfers a retained array on success.
    let array = unsafe { CFRetained::from_raw(array) };
    let values = cf_objects(&array);
    if values.len() != names.len() {
        return Err(invalid());
    }
    Ok(values.iter().collect())
}

fn boolean(element: &AXUIElement, name: &CFString) -> io::Result<bool> {
    Ok(attribute::<CFBoolean>(element, name)?.is_some_and(|value| value.value()))
}

fn require_settable(element: &AXUIElement, name: &CFString) -> io::Result<()> {
    let mut settable = 0;
    // SAFETY: the out-parameter points to writable storage for the native Boolean.
    let result = unsafe { element.is_attribute_settable(name, NonNull::from(&mut settable)) };
    check(result, "check the window attribute")?;
    if settable != 0 {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The application does not allow this window change.",
        ))
    }
}

fn set_value(element: &AXUIElement, name: &CFString, value: &CFType) -> io::Result<()> {
    // SAFETY: element, name and value are borrowed retained CF objects of the
    // corresponding AX attribute's expected type.
    check(
        unsafe { element.set_attribute_value(name, value) },
        "change a window attribute",
    )
}

fn set_size(element: &AXUIElement, attribute: &CFString, size: CGSize) -> io::Result<()> {
    // SAFETY: the CGSize value matches AXValueType::CGSize and is copied during the call.
    let value = unsafe { AXValue::new(AXValueType::CGSize, NonNull::from(&size).cast()) }
        .ok_or_else(invalid_geometry)?;
    set_value(element, attribute, &value)
}

fn frame_values(position: &CFType, size: &CFType) -> io::Result<Frame> {
    let position_value = position
        .downcast_ref::<AXValue>()
        .ok_or_else(invalid_geometry)?;
    let size_value = size
        .downcast_ref::<AXValue>()
        .ok_or_else(invalid_geometry)?;
    let mut origin = CGPoint::new(0.0, 0.0);
    let mut size = CGSize::new(0.0, 0.0);
    // SAFETY: both initialized out-parameters have the correct size and alignment for
    // their AXValueType. AXValueGetValue checks that the stored type matches.
    if !unsafe {
        position_value.value(AXValueType::CGPoint, NonNull::from(&mut origin).cast())
            && size_value.value(AXValueType::CGSize, NonNull::from(&mut size).cast())
    } {
        return Err(invalid_geometry());
    }
    let frame = Frame { origin, size };
    frame.rect()?;
    Ok(frame)
}

fn invalid_geometry() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "macOS returned unavailable or invalid window geometry.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrangement_preserves_negative_display_coordinates() {
        let external_display = Rect {
            x: -1730,
            y: -340,
            width: 850,
            height: 610,
        };
        assert_eq!(
            Frame::from_rect(external_display).unwrap().rect().unwrap(),
            external_display
        );
    }

    #[test]
    fn rejects_bad_geometry_instead_of_saturating() {
        let zero = Rect {
            x: 0,
            y: 0,
            width: 0,
            height: 400,
        };
        assert_eq!(
            Frame::from_rect(zero).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );

        for origin in [f64::NAN, f64::INFINITY, f64::from(i32::MAX) + 32.0] {
            let frame = Frame {
                origin: CGPoint::new(origin, 0.0),
                size: CGSize::new(500.0, 400.0),
            };
            assert_eq!(frame.rect().unwrap_err().kind(), io::ErrorKind::InvalidData);
        }
    }
}
