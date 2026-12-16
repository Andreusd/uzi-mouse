use crate::core::geometry::{Point, Rect};
use crate::core::grid::MouseButton;
use crate::platform::MouseBackend;
use anyhow::{Context, Result};
use evdev::uinput::{VirtualDevice, VirtualDeviceBuilder};
use evdev::{AbsInfo, AbsoluteAxisType, AttributeSet, EventType, InputEvent, Key, RelativeAxisType, UinputAbsSetup};

const ABS_MAX: i32 = 65535;

/// Linux `/dev/uinput` mouse backend using two virtual devices:
/// 1. `UziMouse-AbsPointer`: absolute pointer (`0..65535`) for instant Grid jumps
/// 2. `UziMouse-RelMouse`: relative mouse for smooth Free-mode movement, clicks & scroll
pub struct UinputMouseBackend {
    abs_dev: VirtualDevice,
    rel_dev: VirtualDevice,
}

impl UinputMouseBackend {
    pub fn new() -> Result<Self> {
        let mut buttons = AttributeSet::<Key>::new();
        buttons.insert(Key::BTN_LEFT);
        buttons.insert(Key::BTN_RIGHT);
        buttons.insert(Key::BTN_MIDDLE);

        let abs_info = AbsInfo::new(0, 0, ABS_MAX, 0, 0, 1);
        let abs_x = UinputAbsSetup::new(AbsoluteAxisType::ABS_X, abs_info);
        let abs_y = UinputAbsSetup::new(AbsoluteAxisType::ABS_Y, abs_info);

        let abs_dev = VirtualDeviceBuilder::new()
            .context("Failed to open /dev/uinput (check udev rule / input group)")?
            .name("UziMouse-AbsPointer")
            .with_keys(&buttons)?
            .with_absolute_axis(&abs_x)?
            .with_absolute_axis(&abs_y)?
            .build()
            .context("Failed to build UziMouse-AbsPointer uinput device")?;

        let mut rel_axes = AttributeSet::<RelativeAxisType>::new();
        rel_axes.insert(RelativeAxisType::REL_X);
        rel_axes.insert(RelativeAxisType::REL_Y);
        rel_axes.insert(RelativeAxisType::REL_WHEEL);
        rel_axes.insert(RelativeAxisType::REL_HWHEEL);

        let rel_dev = VirtualDeviceBuilder::new()
            .context("Failed to open /dev/uinput for relative mouse")?
            .name("UziMouse-RelMouse")
            .with_keys(&buttons)?
            .with_relative_axes(&rel_axes)?
            .build()
            .context("Failed to build UziMouse-RelMouse uinput device")?;

        Ok(Self { abs_dev, rel_dev })
    }

    fn map_button(button: MouseButton) -> Key {
        match button {
            MouseButton::Left => Key::BTN_LEFT,
            MouseButton::Right => Key::BTN_RIGHT,
            MouseButton::Middle => Key::BTN_MIDDLE,
        }
    }
}

impl MouseBackend for UinputMouseBackend {
    fn move_absolute(&mut self, target: Point, desktop_bbox: Rect) -> Result<()> {
        let norm_x = ((target.x - desktop_bbox.x) / desktop_bbox.width.max(1.0)).clamp(0.0, 1.0);
        let norm_y = ((target.y - desktop_bbox.y) / desktop_bbox.height.max(1.0)).clamp(0.0, 1.0);

        let abs_x = (norm_x * ABS_MAX as f64).round() as i32;
        let abs_y = (norm_y * ABS_MAX as f64).round() as i32;

        self.abs_dev.emit(&[
            InputEvent::new(EventType::ABSOLUTE, AbsoluteAxisType::ABS_X.0, abs_x),
            InputEvent::new(EventType::ABSOLUTE, AbsoluteAxisType::ABS_Y.0, abs_y),
        ])?;
        Ok(())
    }

    fn move_relative(&mut self, dx: i32, dy: i32) -> Result<()> {
        let mut events = Vec::with_capacity(2);
        if dx != 0 {
            events.push(InputEvent::new(
                EventType::RELATIVE,
                RelativeAxisType::REL_X.0,
                dx,
            ));
        }
        if dy != 0 {
            events.push(InputEvent::new(
                EventType::RELATIVE,
                RelativeAxisType::REL_Y.0,
                dy,
            ));
        }
        if !events.is_empty() {
            self.rel_dev.emit(&events)?;
        }
        Ok(())
    }

    fn button_down(&mut self, button: MouseButton) -> Result<()> {
        let key = Self::map_button(button);
        self.rel_dev
            .emit(&[InputEvent::new(EventType::KEY, key.code(), 1)])?;
        Ok(())
    }

    fn button_up(&mut self, button: MouseButton) -> Result<()> {
        let key = Self::map_button(button);
        self.rel_dev
            .emit(&[InputEvent::new(EventType::KEY, key.code(), 0)])?;
        Ok(())
    }

    fn scroll(&mut self, dx: i32, dy: i32) -> Result<()> {
        let mut events = Vec::with_capacity(2);
        if dy != 0 {
            events.push(InputEvent::new(
                EventType::RELATIVE,
                RelativeAxisType::REL_WHEEL.0,
                dy,
            ));
        }
        if dx != 0 {
            events.push(InputEvent::new(
                EventType::RELATIVE,
                RelativeAxisType::REL_HWHEEL.0,
                dx,
            ));
        }
        if !events.is_empty() {
            self.rel_dev.emit(&events)?;
        }
        Ok(())
    }
}
