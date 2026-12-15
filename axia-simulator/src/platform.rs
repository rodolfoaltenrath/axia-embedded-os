use std::time::Instant;
use std::{
    fmt,
    ops::{Deref, DerefMut},
};

use axia_hal::{video::PixelRows, Input, Platform, Queue};
use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::Sample;
use axia_ui::{Event, Screen};
use minifb::Window;

pub const WIDTH: usize = 480;
pub const HEIGHT: usize = 272;

/// Presentation is the only part that depends on the desktop window.
pub trait Presenter {
    type Error;
    fn present(&mut self, pixels: &[u32]) -> Result<(), Self::Error>;
}
impl Presenter for Window {
    type Error = minifb::Error;
    fn present(&mut self, pixels: &[u32]) -> Result<(), Self::Error> {
        self.update_with_buffer(pixels, WIDTH, HEIGHT)
    }
}

/// An optional host-side failure for exercising the normal retry path.
pub struct FaultInjectingPresenter<P> {
    inner: P,
    interrupted: bool,
}
impl<P> FaultInjectingPresenter<P> {
    pub fn new(inner: P) -> Self {
        Self {
            inner,
            interrupted: false,
        }
    }
    pub fn toggle_interruption(&mut self) -> bool {
        self.interrupted = !self.interrupted;
        self.interrupted
    }
    pub fn interrupted(&self) -> bool {
        self.interrupted
    }
}
impl<P> Deref for FaultInjectingPresenter<P> {
    type Target = P;
    fn deref(&self) -> &P {
        &self.inner
    }
}
impl<P> DerefMut for FaultInjectingPresenter<P> {
    fn deref_mut(&mut self) -> &mut P {
        &mut self.inner
    }
}
#[derive(Debug)]
pub enum PresentationError<E> {
    Simulated,
    Host(E),
}
impl<E: fmt::Display> fmt::Display for PresentationError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Simulated => f.write_str("interrupção simulada"),
            Self::Host(error) => write!(f, "{error}"),
        }
    }
}
impl<P: Presenter> Presenter for FaultInjectingPresenter<P> {
    type Error = PresentationError<P::Error>;
    fn present(&mut self, pixels: &[u32]) -> Result<(), Self::Error> {
        if self.interrupted {
            return Err(PresentationError::Simulated);
        }
        self.inner.present(pixels).map_err(PresentationError::Host)
    }
}

pub struct DesktopPlatform<P> {
    pub presenter: P,
    framebuffer: Vec<u8>,
    pixels: Vec<u32>,
    inputs: Queue<Input, 64>,
    dropped_inputs: u32,
    input_loss_pending: bool,
    telemetry: Option<Sample>,
    started: Instant,
}
impl<P> DesktopPlatform<P> {
    pub fn new(presenter: P) -> Self {
        Self {
            presenter,
            framebuffer: vec![0; WIDTH * HEIGHT * 4],
            pixels: vec![0; WIDTH * HEIGHT],
            inputs: Queue::new(),
            dropped_inputs: 0,
            input_loss_pending: false,
            telemetry: None,
            started: Instant::now(),
        }
    }
    pub fn push(&mut self, input: Input) -> Result<(), &'static str> {
        self.inputs
            .push(input)
            .map_err(|_| "fila de entrada do simulador cheia")
    }
    /// Keep accepted commands in FIFO order and account for rejected ones.
    pub fn enqueue(&mut self, input: Input) {
        if self.push(input).is_err() {
            self.dropped_inputs = self.dropped_inputs.saturating_add(1);
            self.input_loss_pending = true;
        }
    }
    pub fn dropped_inputs(&self) -> u32 {
        self.dropped_inputs
    }
    /// Take the loss indication independently of the saturated diagnostic count.
    pub fn take_input_loss(&mut self) -> bool {
        std::mem::take(&mut self.input_loss_pending)
    }
    /// All simulator deadlines and capture times use this same epoch.
    pub fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }
    pub fn set_telemetry(&mut self, sample: Sample) {
        self.telemetry = Some(sample);
    }
}
impl<P: Presenter> Platform for DesktopPlatform<P> {
    type PresentError = P::Error;
    fn poll_input(&mut self) -> Option<Input> {
        self.inputs.pop()
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        self.telemetry.take()
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        Some(self.now_ms())
    }
    fn framebuffer(&mut self) -> Framebuffer<'_> {
        Framebuffer::new(
            &mut self.framebuffer,
            WIDTH as u32,
            HEIGHT as u32,
            WIDTH * 4,
            PixelFormat::Xrgb8888,
        )
        .expect("framebuffer válido")
    }
    fn present(&mut self) -> Result<(), Self::PresentError> {
        self.present_damage(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32))
    }
    fn present_damage(&mut self, damage: Rect) -> Result<(), Self::PresentError> {
        let rows = PixelRows::new(
            PixelFormat::Xrgb8888,
            (WIDTH as u32, HEIGHT as u32),
            (WIDTH * 4, WIDTH * 4),
            (self.framebuffer.len(), self.pixels.len() * 4),
            damage,
        )
        .expect("superfícies válidas");
        for row in rows {
            let pixels = &mut self.pixels[row.destination.start / 4..row.destination.end / 4];
            for (pixel, bytes) in pixels
                .iter_mut()
                .zip(self.framebuffer[row.source].as_chunks::<4>().0.iter())
            {
                *pixel = u32::from_le_bytes(*bytes);
            }
        }
        self.presenter.present(&self.pixels)
    }
}

/// Convert gesture navigation to the same commands used by other inputs.
pub fn gesture_input(event: Event) -> Input {
    match event {
        Event::Next => Input::Next,
        Event::Previous => Input::Previous,
        Event::Home | Event::Select(Screen::Home) => Input::Home,
        Event::Select(Screen::Engine) => Input::Engine,
        Event::Select(Screen::Trip) => Input::Trip,
        Event::ToggleTheme => Input::ToggleTheme,
        Event::ToggleContrast => Input::ToggleContrast,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axia_kernel::Kernel;
    use axia_telemetry::Telemetry;

    #[derive(Default)]
    struct TestPresenter {
        calls: usize,
        nonzero: bool,
        fail: bool,
    }
    impl Presenter for TestPresenter {
        type Error = ();
        fn present(&mut self, pixels: &[u32]) -> Result<(), ()> {
            self.calls += 1;
            self.nonzero = pixels.iter().any(|p| *p != 0);
            if self.fail {
                Err(())
            } else {
                Ok(())
            }
        }
    }
    #[test]
    fn desktop_adapter_uses_kernel_and_retains_queued_events() {
        let mut platform = DesktopPlatform::new(TestPresenter::default());
        let mut kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
        platform.set_telemetry(Sample::uniform(
            Telemetry::default(),
            Some(platform.now_ms()),
        ));
        for _ in 0..33 {
            platform.push(Input::Next).unwrap();
        }
        let first = kernel.run_once(&mut platform).unwrap();
        assert_eq!(first.inputs, 32);
        assert!(first.more_input_possible && first.presented && first.received_telemetry);
        assert_eq!(kernel.screen(), Screen::Trip);
        assert!(platform.presenter.nonzero);
        let second = kernel.run_once(&mut platform).unwrap();
        assert_eq!(second.inputs, 1);
        assert!(!second.more_input_possible && second.presented && !second.received_telemetry);
        assert_eq!(kernel.screen(), Screen::Home);
        let idle = kernel.run_once(&mut platform).unwrap();
        assert!(!idle.presented);
        assert_eq!(platform.presenter.calls, 2);
    }
    #[test]
    fn delayed_samples_keep_capture_times_and_expire_before_render() {
        use axia_telemetry::{CaptureTimes, Reading};
        use std::time::Duration;

        let mut platform = DesktopPlatform::new(TestPresenter::default());
        platform.started = Instant::now().checked_sub(Duration::from_secs(10)).unwrap();
        let sample = Sample {
            data: Telemetry {
                speed: Reading::valid(65),
                rpm: Reading::valid(2_000),
                ..Telemetry::default()
            },
            captured_at_ms: CaptureTimes {
                speed: Some(0),
                rpm: Some(1),
                ..CaptureTimes::default()
            },
        };
        platform.set_telemetry(sample);
        assert_eq!(platform.take_telemetry(), Some(sample));
        platform.set_telemetry(sample);
        let mut kernel =
            Kernel::with_telemetry_timeout(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32), 5_000);
        let delayed = kernel.run_once(&mut platform).unwrap();
        assert!(delayed.received_telemetry && delayed.presented);
        assert_eq!(delayed.next_telemetry_deadline_ms, None);
        let stale_pixels = platform.pixels.clone();

        let captured_at = platform.now_ms();
        platform.set_telemetry(Sample::uniform(sample.data, Some(captured_at)));
        let fresh = kernel.run_once(&mut platform).unwrap();
        assert_eq!(fresh.next_telemetry_deadline_ms, Some(captured_at + 5_000));
        assert!(fresh.rendered && fresh.presented);
        assert_ne!(platform.pixels, stale_pixels);
    }
    #[test]
    fn desktop_framebuffer_survives_failed_presentation() {
        let mut platform = DesktopPlatform::new(TestPresenter {
            fail: true,
            ..TestPresenter::default()
        });
        let mut kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
        assert_eq!(kernel.run_once(&mut platform), Err(()));
        let original_pixels = platform.pixels.clone();
        assert!(platform.presenter.nonzero);
        platform.presenter.fail = false;
        let retry = kernel.run_once(&mut platform).unwrap();
        assert!(!retry.rendered && retry.presented);
        assert_eq!(platform.pixels, original_pixels);
        assert_eq!(platform.presenter.calls, 2);
    }
    #[test]
    fn desktop_partial_presentation_updates_only_clipped_pixels() {
        let mut platform = DesktopPlatform::new(TestPresenter::default());
        platform.pixels.fill(0xdead_beef);
        for (index, bytes) in platform
            .framebuffer
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            bytes.copy_from_slice(&(index as u32).to_le_bytes());
        }
        platform
            .present_damage(Rect::new(-2, HEIGHT as i32 - 2, 5, 4))
            .unwrap();
        for (index, value) in platform.pixels.iter().enumerate() {
            let x = index % WIDTH;
            let y = index / WIDTH;
            let expected = if x < 3 && y >= HEIGHT - 2 {
                index as u32
            } else {
                0xdead_beef
            };
            assert_eq!(*value, expected, "pixel {x},{y}");
        }
    }
    #[test]
    fn desktop_retry_presents_damage_accumulated_during_outage() {
        use axia_kernel::presentation::RetryDelay;
        use std::time::Duration;

        #[derive(Default)]
        struct Capture {
            fail: bool,
            calls: usize,
            screen: Vec<u32>,
        }
        impl Presenter for Capture {
            type Error = ();
            fn present(&mut self, pixels: &[u32]) -> Result<(), ()> {
                self.calls += 1;
                if self.fail {
                    return Err(());
                }
                self.screen = pixels.to_vec();
                Ok(())
            }
        }
        let mut platform = DesktopPlatform::new(FaultInjectingPresenter::new(Capture::default()));
        let mut kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
        let mut retry = RetryDelay::new(60_000).unwrap();
        assert!(super::super::simulator_iteration(&mut kernel, &mut platform, &mut retry).is_ok());
        let before = platform.presenter.screen.clone();
        assert!(platform.presenter.toggle_interruption());
        kernel.invalidate_framebuffer();
        platform.enqueue(Input::Engine);
        assert!(matches!(
            super::super::simulator_iteration(&mut kernel, &mut platform, &mut retry),
            Err(super::super::SimulatorIterationError::Present {
                error: PresentationError::Simulated,
                retry_fault: None
            })
        ));
        platform.enqueue(Input::Trip);
        assert!(super::super::simulator_iteration(&mut kernel, &mut platform, &mut retry).is_ok());
        assert_eq!(platform.presenter.calls, 1);
        assert_eq!(platform.presenter.screen, before);
        assert_eq!(kernel.screen(), Screen::Trip);

        platform.started = Instant::now()
            .checked_sub(Duration::from_secs(120))
            .unwrap();
        assert!(!platform.presenter.toggle_interruption());
        assert!(super::super::simulator_iteration(&mut kernel, &mut platform, &mut retry).is_ok());
        assert_eq!(platform.presenter.calls, 2);
        assert_ne!(platform.presenter.screen, before);
        let expected: Vec<_> = platform
            .framebuffer
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| u32::from_le_bytes(*pixel))
            .collect();
        assert_eq!(platform.presenter.screen, expected);

        // A real host error follows the same retry path without a forced
        // framebuffer invalidation; changes made meanwhile must also survive.
        platform.presenter.fail = true;
        platform.enqueue(Input::Engine);
        assert!(matches!(
            super::super::simulator_iteration(&mut kernel, &mut platform, &mut retry),
            Err(super::super::SimulatorIterationError::Present {
                error: PresentationError::Host(()),
                retry_fault: None
            })
        ));
        platform.enqueue(Input::Home);
        assert!(super::super::simulator_iteration(&mut kernel, &mut platform, &mut retry).is_ok());
        assert_eq!(kernel.screen(), Screen::Home);
        platform.started = Instant::now()
            .checked_sub(Duration::from_secs(240))
            .unwrap();
        platform.presenter.fail = false;
        assert!(super::super::simulator_iteration(&mut kernel, &mut platform, &mut retry).is_ok());
        let expected: Vec<_> = platform
            .framebuffer
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| u32::from_le_bytes(*pixel))
            .collect();
        assert_eq!(platform.presenter.screen, expected);
    }
    #[test]
    fn injected_failure_does_not_hide_real_presenter_errors() {
        let mut presenter = FaultInjectingPresenter::new(TestPresenter {
            fail: true,
            ..TestPresenter::default()
        });
        assert!(matches!(
            presenter.present(&[]),
            Err(PresentationError::Host(()))
        ));
        assert!(presenter.toggle_interruption());
        assert!(matches!(
            presenter.present(&[]),
            Err(PresentationError::Simulated)
        ));
        assert_eq!(presenter.calls, 1);
        assert!(!presenter.toggle_interruption());
        presenter.fail = false;
        assert!(presenter.present(&[]).is_ok());
        assert_eq!(presenter.calls, 2);
    }
    #[test]
    fn full_input_queue_reports_error_and_preserves_existing_commands() {
        let mut platform = DesktopPlatform::new(TestPresenter::default());
        for _ in 0..64 {
            platform.push(Input::Next).unwrap();
        }
        assert!(platform.push(Input::Home).is_err());
        let mut kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
        assert_eq!(kernel.run_once(&mut platform).unwrap().inputs, 32);
        assert_eq!(kernel.run_once(&mut platform).unwrap().inputs, 32);
        assert_eq!(kernel.screen(), Screen::Engine);
        platform.push(Input::Home).unwrap();
        assert_eq!(kernel.run_once(&mut platform).unwrap().inputs, 1);
        assert_eq!(kernel.screen(), Screen::Home);
    }
    #[test]
    fn saturated_queue_counts_dropped_commands_and_continues() {
        let mut platform = DesktopPlatform::new(TestPresenter::default());
        for _ in 0..64 {
            platform.enqueue(Input::Next);
        }
        platform.enqueue(Input::Home);
        platform.enqueue(Input::Trip);
        assert_eq!(platform.dropped_inputs(), 2);
        let mut kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
        assert_eq!(kernel.run_once(&mut platform).unwrap().inputs, 32);
        assert_eq!(kernel.run_once(&mut platform).unwrap().inputs, 32);
        assert_eq!(kernel.screen(), Screen::Engine);
        platform.enqueue(Input::Home);
        assert_eq!(kernel.run_once(&mut platform).unwrap().inputs, 1);
        assert_eq!(kernel.screen(), Screen::Home);
        assert_eq!(platform.dropped_inputs(), 2);
    }

    #[test]
    fn input_loss_remains_observable_after_diagnostic_count_saturates() {
        let mut platform = DesktopPlatform::new(TestPresenter::default());
        for _ in 0..64 {
            platform.push(Input::Next).unwrap();
        }
        platform.dropped_inputs = u32::MAX;
        assert!(!platform.take_input_loss());
        platform.enqueue(Input::Home);
        assert_eq!(platform.dropped_inputs(), u32::MAX);
        assert!(platform.take_input_loss());
        assert!(!platform.take_input_loss());
        platform.enqueue(Input::Trip);
        assert!(platform.take_input_loss());
        assert_eq!(platform.dropped_inputs(), u32::MAX);
    }
}
