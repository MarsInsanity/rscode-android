//! A single-display [`PlatformDisplay`] backed by the Android configuration.
//!
//! Android presents one logical display to a normal app; size and density are
//! updated from `MainEvent::WindowResized` / `MainEvent::ConfigChanged`.

use std::{cell::RefCell, fmt, time::Duration};

use gpui::{px, size, Bounds, DevicePixels, DisplayId, PlatformDisplay, Point, Size};

/// Refresh rate assumed when the platform exposes nothing better.
///
/// Android has no cheap, universal per-display refresh query from the NDK;
/// `Display.getRefreshRate()` is available through the Java bridge but is only
/// consulted by the runtime agent when it wants exact pacing. 60 Hz is the safe
/// default and GPUI treats the value as advisory.
const DEFAULT_REFRESH: Duration = Duration::from_nanos(16_666_666);

#[derive(Clone, Copy)]
pub(crate) struct DisplayMetrics {
    /// Physical pixels of the current surface.
    pub(crate) size_px: Size<DevicePixels>,
    /// Logical-pixel scale factor (`density_dpi / 160`).
    pub(crate) scale_factor: f32,
}

impl Default for DisplayMetrics {
    fn default() -> Self {
        Self {
            size_px: size(DevicePixels(0), DevicePixels(0)),
            scale_factor: 1.0,
        }
    }
}

pub(crate) struct AndroidDisplay {
    id: DisplayId,
    metrics: RefCell<DisplayMetrics>,
}

impl AndroidDisplay {
    pub(crate) fn new(metrics: DisplayMetrics) -> Self {
        Self {
            id: DisplayId::new(1),
            metrics: RefCell::new(metrics),
        }
    }

    pub(crate) fn set_metrics(&self, metrics: DisplayMetrics) {
        *self.metrics.borrow_mut() = metrics;
    }

    pub(crate) fn metrics(&self) -> DisplayMetrics {
        *self.metrics.borrow()
    }
}

impl PlatformDisplay for AndroidDisplay {
    fn id(&self) -> DisplayId {
        self.id
    }

    fn uuid(&self) -> anyhow::Result<uuid::Uuid> {
        // Android does not expose a stable display UUID to apps. Returning a
        // constant is better than an error: GPUI uses it for persisting window
        // placement, and there is only one display to place windows on.
        Ok(uuid::Uuid::from_u128(
            0x616e_6472_6f69_642d_6469_7370_6c61_7900,
        ))
    }

    fn bounds(&self) -> Bounds<gpui::Pixels> {
        let metrics = self.metrics();
        Bounds::new(
            Point::default(),
            size(
                px(metrics.size_px.width.0 as f32 / metrics.scale_factor),
                px(metrics.size_px.height.0 as f32 / metrics.scale_factor),
            ),
        )
    }

    fn refresh_interval(&self) -> Option<Duration> {
        Some(DEFAULT_REFRESH)
    }

    fn visible_bounds(&self) -> Bounds<gpui::Pixels> {
        // The ANativeWindow already excludes the status/navigation bars when the
        // activity is not drawing edge-to-edge, so visible bounds equal bounds.
        self.bounds()
    }
}

impl fmt::Debug for AndroidDisplay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let metrics = self.metrics();
        f.debug_struct("AndroidDisplay")
            .field("id", &self.id)
            .field("size_px", &metrics.size_px)
            .field("scale_factor", &metrics.scale_factor)
            .finish()
    }
}
