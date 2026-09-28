//! The Windows Graphics Capture frame source.
//!
//! One rule governs this file: the producer never blocks. It copies the frame
//! it was handed and offers it to the bounded pipe; if the encoder is behind,
//! the frame is dropped and counted. The consumer (the [`FrameReceiver`] half
//! driven by `super::run`) owns the frame budget and is the only thing that
//! decides when the session ends. That split is what keeps memory bounded
//! without a second queue.

use std::time::Instant;

use super::error::WgcError;
use super::frame::{CropRect, FramePipe, RawFrame, RegionRect};
use super::target::{ItemTarget, ScreenTarget};

/// The plan handed to the capture thread through `Settings::flags`, which is
/// the only channel `windows-capture` offers into the handler constructor.
#[derive(Debug)]
pub(crate) struct SourcePlan {
    pub(crate) region: Option<RegionRect>,
    pub(crate) pipe: FramePipe,
}

/// The `GraphicsCaptureApiHandler` implementation: real pixels, pushed into a
/// bounded pipe, never queued anywhere else.
#[derive(Debug)]
pub(crate) struct PixelSource {
    region: Option<RegionRect>,
    crop: Option<CropRect>,
    pipe: FramePipe,
    /// De-padding scratch, reused across frames so the steady state does not
    /// allocate twice per frame.
    scratch: Vec<u8>,
    started: Instant,
    sequence: u64,
    item_size: Option<(u32, u32)>,
}

impl PixelSource {
    /// Take the frame's pixels, cropped when the target is a region.
    ///
    /// The returned `Vec` is a fresh copy: `FrameBuffer` borrows the mapped
    /// staging texture, and the capture surface must be released before this
    /// callback returns, so the pixels cannot outlive it by reference.
    fn copy_pixels(
        &mut self,
        frame: &mut windows_capture::frame::Frame<'_>,
    ) -> Result<(u32, u32, Vec<u8>), WgcError> {
        let (width, height) = (frame.width(), frame.height());
        // The crop is resolved against the item's *measured* size, not a
        // declared one, so a region can never read past the surface.
        if self.crop.is_none() {
            if let Some(region) = self.region {
                self.crop = Some(region.crop_within(width, height)?);
            }
        }
        let buffer = match self.crop {
            Some(crop) => frame
                .buffer_crop(crop.start_x, crop.start_y, crop.end_x, crop.end_y)
                .map_err(|error| WgcError::EncoderPipe(format!("crop failed: {error}")))?,
            None => frame
                .buffer()
                .map_err(|error| WgcError::EncoderPipe(format!("frame map failed: {error}")))?,
        };
        let out = (buffer.width(), buffer.height());
        let rgba = buffer.as_nopadding_buffer(&mut self.scratch).to_vec();
        Ok((out.0, out.1, rgba))
    }
}

#[cfg(windows)]
mod platform {
    use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
    use windows_capture::frame::Frame;
    use windows_capture::graphics_capture_api::InternalCaptureControl;
    use windows_capture::monitor::Monitor;
    use windows_capture::settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
        GraphicsCaptureItemType, MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
    };
    use windows_capture::window::Window;

    use super::{
        FramePipe, ItemTarget, PixelSource, RawFrame, RegionRect, ScreenTarget, SourcePlan,
        WgcError,
    };
    use std::time::Instant;

    impl GraphicsCaptureApiHandler for PixelSource {
        type Flags = SourcePlan;
        type Error = WgcError;

        fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
            let plan = ctx.flags;
            Ok(PixelSource {
                region: plan.region,
                crop: None,
                pipe: plan.pipe,
                scratch: Vec::new(),
                started: Instant::now(),
                sequence: 0,
                item_size: None,
            })
        }

        fn on_frame_arrived(
            &mut self,
            frame: &mut Frame<'_>,
            _control: InternalCaptureControl,
        ) -> Result<(), Self::Error> {
            let (width, height, rgba) = self.copy_pixels(frame)?;
            match self.item_size {
                // A resized item mid-segment would desynchronise the rawvideo
                // stream, so it is reported rather than fed.
                Some(previous) if previous != (width, height) => {
                    return Err(WgcError::FrameSizeChanged {
                        first: format!("{}x{}", previous.0, previous.1),
                        later: format!("{width}x{height}"),
                    });
                }
                Some(_) => {}
                None => self.item_size = Some((width, height)),
            }

            self.sequence += 1;
            self.pipe.push(RawFrame {
                sequence: self.sequence,
                // The recording clock, from a monotonic `Instant`.
                // `Frame::timestamp` is `SystemRelativeTime`, a QPC value that
                // would need the QPC epoch before it is a duration.
                timestamp_ms: self.started.elapsed().as_millis() as u64,
                width,
                height,
                rgba,
            });
            Ok(())
        }

        fn on_closed(&mut self) -> Result<(), Self::Error> {
            // The item went away (window destroyed, monitor removed). The crate
            // posts WM_QUIT on this event, so the capture thread ends and the
            // consumer sees it through `CaptureControl::is_finished`. Returning
            // an error here would also fire during our own teardown.
            Ok(())
        }
    }

    fn settings<T>(item: T, plan: SourcePlan) -> Settings<SourcePlan, T>
    where
        T: TryInto<GraphicsCaptureItemType>,
    {
        Settings::new(
            item,
            // A recording without the pointer is not what the user sees, so
            // the cursor is requested explicitly rather than left to whatever
            // the OS default happens to be.
            CursorCaptureSettings::WithCursor,
            // The yellow "being captured" border is a privacy affordance for
            // other users; keeping it in the file would be noise.
            DrawBorderSettings::WithoutBorder,
            SecondaryWindowSettings::Default,
            // Left at the OS default. Setting it throttles eligibility, it does
            // not make the cadence constant, so the consumer paces instead.
            MinimumUpdateIntervalSettings::Default,
            DirtyRegionSettings::Default,
            ColorFormat::Rgba8,
            plan,
        )
    }

    /// Start the capture thread over an already-selected item.
    ///
    /// The item is passed as the `Monitor`/`Window` itself rather than as a
    /// converted `GraphicsCaptureItemType`, because that enum is not `Send`
    /// (its `Unknown` arm owns a `WinRT` guard) and the thread bound requires
    /// `Send`. The conversion happens on the capture thread instead.
    fn start_with<T>(
        item: T,
        label: &str,
        region: Option<RegionRect>,
        pipe: FramePipe,
    ) -> Result<CaptureControl<PixelSource, WgcError>, WgcError>
    where
        T: TryInto<GraphicsCaptureItemType> + Send + 'static,
    {
        PixelSource::start_free_threaded(settings(item, SourcePlan { region, pipe }))
            .map_err(|error| WgcError::TargetNotFound(format!("{label}: {error}")))
    }

    /// Open the capture item for `target` and start the capture thread.
    pub(crate) fn start(
        target: ScreenTarget,
        region: Option<RegionRect>,
        pipe: FramePipe,
    ) -> Result<CaptureControl<PixelSource, WgcError>, WgcError> {
        match target.item() {
            ItemTarget::Monitor { index } => {
                if index < 1 {
                    return Err(WgcError::TargetNotFound(format!(
                        "monitor index {index} is not one-based"
                    )));
                }
                let monitor = Monitor::from_index(index).map_err(|error| {
                    WgcError::TargetNotFound(format!("monitor #{index}: {error}"))
                })?;
                start_with(monitor, &target.describe(), region, pipe)
            }
            ItemTarget::Window { hwnd } => {
                let window = Window::from_raw_hwnd(hwnd as *mut std::ffi::c_void);
                if !window.is_valid() {
                    return Err(WgcError::TargetNotFound(format!(
                        "window hwnd 0x{hwnd:x} is not a capturable top-level window"
                    )));
                }
                start_with(window, &target.describe(), region, pipe)
            }
        }
    }

    /// Is the Graphics Capture API present on this host at all? Checked before
    /// any device is opened so the failure names the API, not a device.
    pub(crate) fn is_supported() -> bool {
        windows_capture::graphics_capture_api::GraphicsCaptureApi::is_supported().unwrap_or(false)
    }
}

#[cfg(windows)]
pub(crate) use platform::{is_supported, start};

#[cfg(not(windows))]
/// Off Windows there is no capture API at all, and saying so is the whole
/// behaviour. The rest of `wind-capture` still builds.
pub(crate) fn start(
    _target: ScreenTarget,
    _region: Option<RegionRect>,
    _pipe: FramePipe,
) -> Result<(), WgcError> {
    Err(WgcError::UnsupportedPlatform)
}

/// Off Windows the API probe is trivially false.
#[cfg(not(windows))]
pub(crate) fn is_supported() -> bool {
    false
}
