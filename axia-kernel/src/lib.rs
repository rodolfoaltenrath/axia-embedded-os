//! Hardware-independent execution coordinator for Axia.
//!
//! This library is not a bootable kernel: a future platform must initialize hardware,
//! supply input and telemetry, present the framebuffer and arrange idle/wakeup.
#![no_std]

pub mod boot_history;
pub mod fault_record;
pub mod presentation;
pub mod timers;
pub mod watchdog;

use axia_hal::{Input, Platform, WaitPlatform};
use axia_render::{Framebuffer, Rect};
use axia_telemetry::{Freshness, Status, Telemetry, Timeouts};
use axia_ui::{Appearance, Dashboard, Event, Screen};

/// Clock status for this iteration, including a fault retained after a failed
/// presentation. A regressed clock is untrusted until it reaches the greatest
/// time previously observed here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockStatus {
    Available,
    Unavailable,
    WentBackwards,
}

/// A clock fault observed outside the kernel's own sampling path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockFault {
    Unavailable,
    WentBackwards,
}

/// Outcome of an iteration; this alone does not guarantee sleep is race-free.
#[derive(Debug, PartialEq, Eq)]
pub struct Iteration {
    pub inputs: usize,
    pub received_telemetry: bool,
    pub rendered: bool,
    pub presented: bool,
    pub more_input_possible: bool,
    pub next_telemetry_deadline_ms: Option<u64>,
    pub clock_status: ClockStatus,
}

/// Execution and wait errors are distinct; a failed presentation is retried
/// by the next iteration, and a failed wait must not be treated as sleep.
#[derive(Debug, PartialEq, Eq)]
pub enum DriveError<P, W> {
    Present(P),
    Wait(W),
}

#[derive(Debug, PartialEq, Eq)]
pub struct DriveResult {
    pub iteration: Iteration,
    /// True means the platform wait method was invoked, not necessarily that
    /// the CPU entered sleep (work may already have been pending).
    pub waited: bool,
}

/// Retry scheduling faults are distinct from presentation errors. When both
/// occur in one attempt, retain the presentation error as well as the fault.
#[derive(Debug, PartialEq, Eq)]
pub enum RetryIterationError<P> {
    Clock(presentation::RetryFault),
    Present {
        error: P,
        retry_fault: Option<presentation::RetryFault>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum RetryDriveError<P, W> {
    Iteration(RetryIterationError<P>),
    Wait(W),
}

/// Bounded counters since boot or the last explicit reset. Each saturates at
/// u32::MAX. A wait call may return immediately or wake spuriously, so it does
/// not measure time spent asleep. These counters are not persistent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Diagnostics {
    pub iterations: u32,
    pub inputs: u32,
    pub input_limit_hits: u32,
    pub telemetry_samples: u32,
    pub renders: u32,
    pub presentations: u32,
    pub presentation_errors: u32,
    pub wait_calls: u32,
    pub wait_errors: u32,
}
/// Coordinates one bounded iteration without owning hardware or allocating memory.
pub struct Kernel {
    dashboard: Dashboard,
    present_pending: Option<Rect>,
    freshness: Freshness,
    diagnostics: Diagnostics,
    local_warning: bool,
    last_now_ms: Option<u64>,
    pending_clock_fault: Option<ClockStatus>,
}

impl Kernel {
    /// Starts on Home with every telemetry reading unavailable until a source provides data.
    pub fn new(viewport: Rect) -> Self {
        Self::with_telemetry_timeout(viewport, 5_000)
    }

    /// Expiry is provisional and must be configured for each eventual source.
    pub fn with_telemetry_timeout(viewport: Rect, timeout_ms: u64) -> Self {
        Self::with_telemetry_timeouts(viewport, Timeouts::uniform(timeout_ms))
    }

    pub fn with_telemetry_timeouts(viewport: Rect, timeouts: Timeouts) -> Self {
        Self {
            dashboard: Dashboard::new(viewport),
            present_pending: None,
            freshness: Freshness::with_timeouts(timeouts),
            diagnostics: Diagnostics::default(),
            local_warning: false,
            last_now_ms: None,
            pending_clock_fault: None,
        }
    }
    /// Poll at most 32 commands, render once, and present any pending changes.
    /// `more_input_possible` is conservative: run again before considering sleep.
    /// A failed presentation is retried on the next call, even without new input.
    /// A clock fault observed during failed presentations is reported by the
    /// next successful iteration; samples arriving meanwhile are not trusted
    /// for that report and must be refreshed afterwards.
    pub fn run_once<P: Platform>(
        &mut self,
        platform: &mut P,
    ) -> Result<Iteration, P::PresentError> {
        self.run_iteration(platform, true, None)
    }

    /// Process input and telemetry and retain the resulting damage without
    /// presenting it. Use this while a platform-controlled retry is delayed.
    /// The platform must retain framebuffer contents until presentation succeeds.
    pub fn run_once_deferred<P: Platform>(&mut self, platform: &mut P) -> Iteration {
        // This path never calls a fallible presentation method.
        match self.run_iteration(platform, false, None) {
            Ok(iteration) => iteration,
            Err(_) => unreachable!(),
        }
    }

    /// Process one bounded iteration using a caller-owned retry policy. Between
    /// attempts, keep processing work and retain damage. The retry delay starts
    /// after the failed presentation returns. A clock fault is latched by the
    /// policy; the caller must choose a degraded-mode strategy and coordinate
    /// a new epoch before replacing it. If a clock fault is discovered after
    /// the first read, this may already have processed input, changed the
    /// framebuffer and even presented unavailable data before returning the
    /// error. A fault on the first read returns before processing. This method
    /// never waits for work.
    pub fn run_once_with_retry<P: Platform>(
        &mut self,
        platform: &mut P,
        retry: &mut presentation::RetryDelay,
    ) -> Result<Iteration, RetryIterationError<P::PresentError>> {
        let initial_now = platform.monotonic_ms();
        let may_present = match retry.ready(initial_now) {
            Ok(ready) => ready,
            Err(fault) => {
                self.retain_retry_clock_fault(fault);
                return Err(RetryIterationError::Clock(fault));
            }
        };
        if let Some(now) = initial_now {
            if self.last_now_ms.is_some_and(|last| now < last) {
                retry.latch_clock_fault(presentation::RetryFault::ClockWentBackwards);
            } else {
                // This read was accepted by both the retry policy and the
                // kernel. Preserve it even if the next read fails or regresses
                // and the caller later replaces the retry policy.
                self.last_now_ms = Some(now);
            }
        }
        match self.run_iteration(platform, may_present, Some(&mut *retry)) {
            Ok(iteration) => {
                let fault = retry.deadline().err();
                if iteration.presented {
                    retry.succeeded();
                }
                match fault {
                    Some(fault) => Err(RetryIterationError::Clock(fault)),
                    None => Ok(iteration),
                }
            }
            Err(error) => {
                let retry_fault = match retry.deadline() {
                    Err(fault) => Some(fault),
                    Ok(_) => {
                        let now = platform.monotonic_ms();
                        let fault = retry.failed(now).err();
                        // A valid post-presentation sample belongs to the same
                        // epoch as the kernel, even if the deadline overflows.
                        if matches!(
                            fault,
                            None | Some(presentation::RetryFault::DeadlineOverflow)
                        ) {
                            if let Some(now) = now {
                                self.last_now_ms =
                                    Some(self.last_now_ms.map_or(now, |last| last.max(now)));
                            }
                        }
                        fault
                    }
                };
                if let Some(fault) = retry_fault {
                    self.retain_retry_clock_fault(fault);
                }
                Err(RetryIterationError::Present { error, retry_fault })
            }
        }
    }

    fn retain_retry_clock_fault(&mut self, fault: presentation::RetryFault) {
        match fault {
            presentation::RetryFault::ClockUnavailable => {
                self.report_clock_fault(ClockFault::Unavailable)
            }
            presentation::RetryFault::ClockWentBackwards => {
                self.report_clock_fault(ClockFault::WentBackwards)
            }
            // A representable clock may still be unable to schedule a delay.
            presentation::RetryFault::DeadlineOverflow => {}
        }
    }

    fn run_iteration<P: Platform>(
        &mut self,
        platform: &mut P,
        present: bool,
        mut retry: Option<&mut presentation::RetryDelay>,
    ) -> Result<Iteration, P::PresentError> {
        const LIMIT: usize = 32;
        self.diagnostics.iterations = self.diagnostics.iterations.saturating_add(1);
        let mut events = [None; LIMIT];
        let mut count = 0;
        for slot in &mut events {
            let Some(input) = platform.poll_input() else {
                break;
            };
            *slot = Some(match input {
                Input::Next => Event::Next,
                Input::Previous => Event::Previous,
                Input::Home => Event::Home,
                Input::Engine => Event::Select(Screen::Engine),
                Input::Trip => Event::Select(Screen::Trip),
                Input::ToggleTheme => Event::ToggleTheme,
                Input::ToggleContrast => Event::ToggleContrast,
            });
            count += 1;
        }
        self.diagnostics.inputs = self.diagnostics.inputs.saturating_add(count as u32);
        if count == LIMIT {
            self.diagnostics.input_limit_hits = self.diagnostics.input_limit_hits.saturating_add(1);
        }
        let telemetry = platform.take_telemetry();
        let received_telemetry = telemetry.is_some();
        if let Some(sample) = telemetry {
            self.diagnostics.telemetry_samples =
                self.diagnostics.telemetry_samples.saturating_add(1);
            self.freshness.observe(sample);
        }
        let now = platform.monotonic_ms();
        // Retry timing and telemetry must observe the same sequence of clock
        // reads, including this read between the policy's pre-check and the
        // post-presentation scheduling sample.
        let retry_fault = retry
            .as_deref_mut()
            .and_then(|policy| policy.ready(now).err());
        let sampled_status = match (retry_fault, now) {
            (Some(presentation::RetryFault::ClockUnavailable), _) => ClockStatus::Unavailable,
            (Some(presentation::RetryFault::ClockWentBackwards), _) => ClockStatus::WentBackwards,
            (Some(presentation::RetryFault::DeadlineOverflow), _) => ClockStatus::Unavailable,
            (None, None) => ClockStatus::Unavailable,
            (None, Some(now)) if self.last_now_ms.is_some_and(|last| now < last) => {
                ClockStatus::WentBackwards
            }
            (None, Some(now)) => {
                self.last_now_ms = Some(now);
                ClockStatus::Available
            }
        };
        if let Some(policy) = retry {
            match sampled_status {
                ClockStatus::Unavailable => {
                    policy.latch_clock_fault(presentation::RetryFault::ClockUnavailable)
                }
                ClockStatus::WentBackwards => {
                    policy.latch_clock_fault(presentation::RetryFault::ClockWentBackwards)
                }
                ClockStatus::Available => {}
            }
        }
        if sampled_status != ClockStatus::Available && self.pending_clock_fault.is_none() {
            self.pending_clock_fault = Some(sampled_status);
        }
        let clock_status = self.pending_clock_fault.unwrap_or(sampled_status);
        // If a previous presentation failed, force a visible unavailable
        // snapshot even when newer samples arrived after the clock recovered.
        // Those samples cannot hide the clock fault before it is reported.
        let mut snapshot = self
            .freshness
            .update(if clock_status == ClockStatus::Available {
                now
            } else {
                None
            });
        if self.local_warning && snapshot.status == Status::Normal {
            snapshot.status = Status::Warning;
        }
        let damage = self.step(
            &mut platform.framebuffer(),
            events.into_iter().flatten(),
            Some(snapshot),
        );
        let rendered = damage.is_some();
        if let Some(damage) = damage {
            self.present_pending =
                Some(self.present_pending.map_or(damage, |old| old.union(damage)));
        }
        if rendered {
            self.diagnostics.renders = self.diagnostics.renders.saturating_add(1);
        }
        let presented = present && self.present_pending.is_some();
        if let Some(damage) = self.present_pending.filter(|_| present) {
            if let Err(error) = platform.present_damage(damage) {
                self.diagnostics.presentation_errors =
                    self.diagnostics.presentation_errors.saturating_add(1);
                return Err(error);
            }
            self.diagnostics.presentations = self.diagnostics.presentations.saturating_add(1);
            self.present_pending = None;
        }
        // A deferred framebuffer must still show the fault before subsequent
        // samples can conceal it, as with a failed presentation.
        if self.present_pending.is_none() {
            self.pending_clock_fault = None;
        }
        Ok(Iteration {
            inputs: count,
            received_telemetry,
            rendered,
            presented,
            more_input_possible: count == LIMIT,
            next_telemetry_deadline_ms: self.freshness.deadline_ms(),
            clock_status,
        })
    }

    /// Run one bounded iteration and delegate idle/wakeup to the platform.
    /// The platform owns the atomic pending-work check, timer and sleep.
    /// A failed clock sample suppresses waiting, even without a deadline; the
    /// caller must inspect `clock_status` and arrange bounded fault handling.
    pub fn drive_once<P: WaitPlatform>(
        &mut self,
        platform: &mut P,
    ) -> Result<DriveResult, DriveError<P::PresentError, P::WaitError>> {
        self.drive_once_until(platform, None)
    }

    /// Include an external deadline, such as `Timers::next_deadline`, in the
    /// platform wait. The caller must handle expired timers and use the same
    /// clock domain. Concurrent changes to the external deadline must wake
    /// the platform or be synchronized with its final pending-work check.
    pub fn drive_once_until<P: WaitPlatform>(
        &mut self,
        platform: &mut P,
        external_deadline_ms: Option<u64>,
    ) -> Result<DriveResult, DriveError<P::PresentError, P::WaitError>> {
        let iteration = self.run_once(platform).map_err(DriveError::Present)?;
        self.wait_after_iteration(platform, iteration, external_deadline_ms)
    }

    /// Process work without presenting, then wait using the earliest telemetry
    /// or caller deadline. Pass the presentation retry deadline as an external
    /// deadline; the caller must combine it with all other platform deadlines.
    /// When presentation is pending and no external deadline is supplied,
    /// this method does not wait; the caller must arrange a retry or wakeup.
    pub fn drive_once_deferred_until<P: WaitPlatform>(
        &mut self,
        platform: &mut P,
        external_deadline_ms: Option<u64>,
    ) -> Result<DriveResult, DriveError<P::PresentError, P::WaitError>> {
        let iteration = self.run_once_deferred(platform);
        if self.presentation_pending() && external_deadline_ms.is_none() {
            return Ok(DriveResult {
                iteration,
                waited: false,
            });
        }
        self.wait_after_iteration(platform, iteration, external_deadline_ms)
    }

    /// Process work with bounded presentation retries, then wait for the
    /// earliest of retry, telemetry expiry and the caller's deadline. On a
    /// failed presentation, return immediately after scheduling the next
    /// attempt; the caller should inspect the error and invoke this again.
    /// The platform remains responsible for race-free wakeups, and external
    /// deadlines must use the same clock domain and wake the platform if changed.
    pub fn drive_once_with_retry_until<P: WaitPlatform>(
        &mut self,
        platform: &mut P,
        retry: &mut presentation::RetryDelay,
        external_deadline_ms: Option<u64>,
    ) -> Result<DriveResult, RetryDriveError<P::PresentError, P::WaitError>> {
        let iteration = self
            .run_once_with_retry(platform, retry)
            .map_err(RetryDriveError::Iteration)?;
        let retry_deadline = retry
            .deadline()
            .map_err(|fault| RetryDriveError::Iteration(RetryIterationError::Clock(fault)))?;
        let deadline = match (retry_deadline, external_deadline_ms) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        self.wait_after_iteration(platform, iteration, deadline)
            .map_err(|error| match error {
                DriveError::Wait(error) => RetryDriveError::Wait(error),
                DriveError::Present(_) => unreachable!(),
            })
    }

    fn wait_after_iteration<P: WaitPlatform>(
        &mut self,
        platform: &mut P,
        iteration: Iteration,
        external_deadline_ms: Option<u64>,
    ) -> Result<DriveResult, DriveError<P::PresentError, P::WaitError>> {
        let waited =
            !iteration.more_input_possible && iteration.clock_status == ClockStatus::Available;
        if waited {
            self.diagnostics.wait_calls = self.diagnostics.wait_calls.saturating_add(1);
            let deadline = match (iteration.next_telemetry_deadline_ms, external_deadline_ms) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            if let Err(error) = platform.wait_for_work(deadline) {
                self.diagnostics.wait_errors = self.diagnostics.wait_errors.saturating_add(1);
                return Err(DriveError::Wait(error));
            }
        }
        Ok(DriveResult { iteration, waited })
    }
    /// Whether a retained framebuffer region still needs presentation.
    pub fn presentation_pending(&self) -> bool {
        self.present_pending.is_some()
    }
    pub fn screen(&self) -> Screen {
        self.dashboard.screen()
    }
    /// Current selected palette, including changes made by input events.
    pub fn appearance(&self) -> Appearance {
        self.dashboard.appearance()
    }
    /// Set the selected palette without changing the screen or telemetry.
    /// The platform must wake the loop and run another iteration to present it.
    pub fn set_appearance(&mut self, appearance: Appearance) {
        self.dashboard.set_appearance(appearance);
    }
    /// Retain a clock failure observed by another component in the same epoch.
    /// The next iteration invalidates telemetry even if the clock or producers
    /// have since recovered. A pending visible change must be presented before
    /// the fault is acknowledged; a failed presentation retains it. The first
    /// pending fault wins. The caller must wake the platform and coordinate all
    /// other clock consumers and producers; this does not establish a new epoch.
    pub fn report_clock_fault(&mut self, fault: ClockFault) {
        if self.pending_clock_fault.is_none() {
            self.pending_clock_fault = Some(match fault {
                ClockFault::Unavailable => ClockStatus::Unavailable,
                ClockFault::WentBackwards => ClockStatus::WentBackwards,
            });
        }
    }
    /// Change the UI's viewport, preserving the current screen and telemetry.
    /// The caller must arrange another iteration, including waking an idle loop.
    pub fn set_viewport(&mut self, viewport: Rect) {
        self.dashboard.set_viewport(viewport);
    }
    /// Adopt a separately established clock epoch. Discard existing telemetry
    /// capture-time history and pending clock reports while retaining UI state
    /// and timeout policy.
    /// Before calling, the platform must stop producers, discard old queued
    /// samples and deadlines, and coordinate all other consumers (including
    /// timers, source selectors, trip state and watchdog). Resume producers
    /// only with timestamps from the new trustworthy epoch. Schedule another
    /// iteration to display unavailable data, and wake the platform if needed.
    /// This method cannot distinguish delayed old samples from new captures.
    pub fn begin_clock_epoch(&mut self) {
        self.freshness.begin_clock_epoch();
        self.last_now_ms = None;
        self.pending_clock_fault = None;
    }
    /// Call when the framebuffer is replaced or its retained contents are lost.
    /// The next iteration clears, redraws and presents the whole new buffer,
    /// retaining the UI and telemetry state. Synchronize the swap with all
    /// rendering, presentation and DMA; the platform must wake a sleeping loop.
    /// A failed earlier presentation is superseded by the new full presentation.
    pub fn invalidate_framebuffer(&mut self) {
        self.dashboard.invalidate_framebuffer();
        self.present_pending = None;
    }
    /// Apply a local system warning without modifying or refreshing telemetry.
    /// Unavailable telemetry remains unavailable. The caller combines all
    /// active local faults and arranges a new iteration when this changes.
    pub fn set_local_warning(&mut self, warning: bool) {
        self.local_warning = warning;
    }
    pub fn diagnostics(&self) -> Diagnostics {
        self.diagnostics
    }
    /// Last telemetry processed by the dashboard, including local warning and
    /// freshness changes. A failed presentation can leave the physical display
    /// showing older content; this is not a presentation acknowledgement.
    pub fn telemetry(&self) -> Telemetry {
        self.dashboard.telemetry()
    }
    /// Inspect a clock fault retained after an iteration failed to present.
    /// Reading it does not acknowledge it; a later successful iteration still
    /// reports the fault. `begin_clock_epoch` explicitly discards it as part
    /// of a coordinated recovery. This does not inspect the platform clock.
    pub fn pending_clock_fault(&self) -> Option<ClockStatus> {
        self.pending_clock_fault
    }
    pub fn reset_diagnostics(&mut self) {
        self.diagnostics = Diagnostics::default();
    }

    // Internal rendering path; callers go through run_once so age is always checked.
    fn step(
        &mut self,
        framebuffer: &mut Framebuffer<'_>,
        events: impl IntoIterator<Item = Event>,
        telemetry: Option<Telemetry>,
    ) -> Option<Rect> {
        for event in events {
            self.dashboard.event(event);
        }
        if let Some(snapshot) = telemetry {
            self.dashboard.update(snapshot);
        }
        self.dashboard.render_damage(framebuffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axia_render::PixelFormat;
    use axia_telemetry::Reading;

    #[test]
    fn steps_process_input_and_remain_idle_until_something_changes() {
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut bytes = [0; 480 * 272 * 2];
        let mut fb = Framebuffer::new(&mut bytes, 480, 272, 960, PixelFormat::Rgb565).unwrap();
        assert_eq!(kernel.screen(), Screen::Home);
        assert!(kernel.step(&mut fb, [], None).is_some());
        assert!(kernel.step(&mut fb, [], None).is_none());
        assert!(kernel.step(&mut fb, [Event::Next], None).is_some());
        assert_eq!(kernel.screen(), Screen::Engine);
        let data = Telemetry {
            rpm: Reading::valid(2450),
            ..Telemetry::default()
        };
        assert!(kernel.step(&mut fb, [], Some(data)).is_some());
        assert!(kernel.step(&mut fb, [], Some(data)).is_none());
        assert!(kernel.step(&mut fb, [Event::Home], None).is_some());
        assert_eq!(kernel.screen(), Screen::Home);
    }

    #[test]
    fn dashboard_renders_with_padded_rows_and_no_final_padding() {
        const ROW: usize = 480 * 2;
        const STRIDE: usize = ROW + 8;
        const HEIGHT: usize = 272;
        let mut padded = [0xa5; (HEIGHT - 1) * STRIDE + ROW];
        let mut tight = [0xa5; HEIGHT * ROW];
        let viewport = Rect::new(0, 0, 480, HEIGHT as u32);
        let mut padded_kernel = Kernel::new(viewport);
        let mut tight_kernel = Kernel::new(viewport);
        {
            let mut padded_fb =
                Framebuffer::new(&mut padded, 480, HEIGHT as u32, STRIDE, PixelFormat::Rgb565)
                    .unwrap();
            let mut tight_fb =
                Framebuffer::new(&mut tight, 480, HEIGHT as u32, ROW, PixelFormat::Rgb565).unwrap();
            for event in [None, Some(Event::Next), Some(Event::Home)] {
                assert!(padded_kernel.step(&mut padded_fb, event, None).is_some());
                assert!(tight_kernel.step(&mut tight_fb, event, None).is_some());
            }
        }
        for y in 0..HEIGHT {
            assert_eq!(
                &padded[y * STRIDE..y * STRIDE + ROW],
                &tight[y * ROW..(y + 1) * ROW]
            );
            if y + 1 < HEIGHT {
                assert_eq!(&padded[y * STRIDE + ROW..(y + 1) * STRIDE], &[0xa5; 8]);
            }
        }
    }

    #[test]
    fn appearance_can_be_restored_and_changes_follow_input_without_losing_state() {
        let viewport = Rect::new(0, 0, 480, 272);
        let mut kernel = Kernel::new(viewport);
        let mut pixels = [0; 480 * 272 * 2];
        let mut fb = Framebuffer::new(&mut pixels, 480, 272, 960, PixelFormat::Rgb565).unwrap();
        let preference = Appearance {
            theme: axia_ui::Theme::Night,
            high_contrast: true,
        };
        kernel.set_appearance(preference);
        let data = Telemetry {
            rpm: Reading::valid(2450),
            ..Telemetry::default()
        };
        assert!(kernel
            .step(&mut fb, [Event::Select(Screen::Engine)], Some(data))
            .is_some());
        assert_eq!(kernel.appearance(), preference);
        kernel.set_appearance(preference);
        assert!(kernel.step(&mut fb, [], None).is_none());
        assert!(kernel
            .step(&mut fb, [Event::ToggleContrast], None)
            .is_some());
        assert_eq!(
            kernel.appearance(),
            Appearance {
                high_contrast: false,
                ..preference
            }
        );
        kernel.set_appearance(preference);
        assert!(kernel.step(&mut fb, [], None).is_some());
        assert_eq!(kernel.screen(), Screen::Engine);

        let mut expected_pixels = [0; 480 * 272 * 2];
        let mut expected_fb =
            Framebuffer::new(&mut expected_pixels, 480, 272, 960, PixelFormat::Rgb565).unwrap();
        let mut expected = Kernel::new(viewport);
        expected.set_appearance(preference);
        expected.step(
            &mut expected_fb,
            [Event::Select(Screen::Engine)],
            Some(data),
        );
        assert_eq!(pixels, expected_pixels);
    }

    #[test]
    fn damage_covers_initial_clear_and_accumulates_across_failed_presentations() {
        use axia_telemetry::Sample;

        struct DamagePlatform {
            pixels: [u8; 480 * 272 * 2],
            display: [u8; 480 * 272 * 2],
            sample: Option<Sample>,
            now: u64,
            last: Option<Rect>,
            fail: bool,
        }
        impl Platform for DamagePlatform {
            type PresentError = ();
            fn poll_input(&mut self) -> Option<Input> {
                None
            }
            fn take_telemetry(&mut self) -> Option<Sample> {
                self.sample.take()
            }
            fn monotonic_ms(&mut self) -> Option<u64> {
                Some(self.now)
            }
            fn framebuffer(&mut self) -> Framebuffer<'_> {
                Framebuffer::new(&mut self.pixels, 480, 272, 960, PixelFormat::Rgb565).unwrap()
            }
            fn present(&mut self) -> Result<(), ()> {
                self.present_damage(Rect::new(0, 0, 480, 272))
            }
            fn present_damage(&mut self, damage: Rect) -> Result<(), ()> {
                self.last = Some(damage);
                let area = Rect::new(0, 0, 480, 272).intersect(damage);
                if area.w != 0 && area.h != 0 {
                    for y in area.y as usize..area.y as usize + area.h as usize {
                        let start = y * 960 + area.x as usize * 2;
                        let end = start + area.w as usize * 2;
                        self.display[start..end].copy_from_slice(&self.pixels[start..end]);
                        if self.fail {
                            return Err(());
                        }
                    }
                }
                Ok(())
            }
        }
        let mut data = Telemetry {
            speed: Reading::valid(10),
            engine_temp: Reading::valid(80),
            ..Telemetry::default()
        };
        let mut platform = DamagePlatform {
            pixels: [0xff; 480 * 272 * 2],
            display: [0x55; 480 * 272 * 2],
            sample: Some(Sample::uniform(data, Some(100))),
            now: 100,
            last: None,
            fail: false,
        };
        let mut kernel = Kernel::new(Rect::new(10, 20, 400, 180));
        assert_eq!(kernel.telemetry(), Telemetry::default());
        assert!(kernel.run_once(&mut platform).unwrap().presented);
        assert_eq!(kernel.telemetry().speed, Reading::valid(10));
        assert_eq!(platform.last, Some(Rect::new(0, 0, 480, 272)));
        assert!(platform.display == platform.pixels);

        data.speed = Reading::valid(99);
        platform.now = 101;
        platform.sample = Some(Sample::uniform(data, Some(101)));
        platform.fail = true;
        assert_eq!(kernel.run_once(&mut platform), Err(()));
        assert_eq!(kernel.telemetry().speed, Reading::valid(99));
        let failed = platform.last.unwrap();
        assert!(failed.w < 480 && failed.h < 272);
        assert!(platform.display != platform.pixels);

        data.engine_temp = Reading::valid(120);
        platform.now = 102;
        platform.sample = Some(Sample::uniform(data, Some(102)));
        platform.fail = false;
        assert!(kernel.run_once(&mut platform).unwrap().presented);
        let retried = platform.last.unwrap();
        assert_eq!(retried.union(failed), retried);
        assert_ne!(retried, failed);
        assert!(platform.display == platform.pixels);
    }
    struct TestPlatform {
        pixels: [u8; 480 * 272 * 2],
        remaining: usize,
        presentations: usize,
        fail: bool,
        sample: Option<axia_telemetry::Sample>,
        now: Option<u64>,
    }
    #[test]
    fn local_warning_redraws_without_refreshing_or_masking_telemetry() {
        use axia_telemetry::{Sample, Status};
        let mut platform = TestPlatform {
            pixels: [0; 480 * 272 * 2],
            remaining: 0,
            presentations: 0,
            fail: false,
            sample: Some(Sample::uniform(
                Telemetry {
                    status: Status::Normal,
                    ..Telemetry::default()
                },
                Some(0),
            )),
            now: Some(0),
        };
        let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 0, 480, 272), 10);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        let normal = platform.pixels;
        kernel.set_local_warning(true);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_ne!(platform.pixels, normal);
        assert!(!kernel.run_once(&mut platform).unwrap().rendered);
        kernel.set_local_warning(false);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_eq!(platform.pixels, normal);

        // The local flag never refreshes the original capture timestamp.
        kernel.set_local_warning(true);
        platform.now = Some(10);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        let unavailable = platform.pixels;
        kernel.set_local_warning(false);
        assert!(!kernel.run_once(&mut platform).unwrap().rendered);
        assert_eq!(platform.pixels, unavailable);
    }

    #[test]
    fn missing_required_source_warns_even_if_reported_status_is_normal() {
        use axia_telemetry::{
            aggregate::{Timed, Update},
            sources::{RequiredFields, SourceTimeouts, Sources},
            Status,
        };
        let mut timeouts = SourceTimeouts::uniform([100]);
        timeouts.speed = [10];
        let mut sources = Sources::new(timeouts);
        let speed = |time| Update {
            speed: Some(Timed {
                value: Reading::valid(42),
                captured_at_ms: time,
            }),
            ..Update::default()
        };
        let status = |time| Update {
            status: Some(Timed {
                value: Status::Normal,
                captured_at_ms: time,
            }),
            ..Update::default()
        };
        sources.observe(0, speed(1), Some(1)).unwrap();
        sources.observe(0, status(1), Some(1)).unwrap();
        let mut platform = TestPlatform {
            pixels: [0; 480 * 272 * 2],
            remaining: 0,
            presentations: 0,
            fail: false,
            sample: None,
            now: Some(1),
        };
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let normal = sources.evaluate(Some(1));
        assert!(normal.missing_required(RequiredFields::SPEED).is_empty());
        platform.sample = Some(normal.sample);
        kernel.run_once(&mut platform).unwrap();
        let normal_pixels = platform.pixels;

        sources.observe(0, status(11), Some(11)).unwrap();
        let failed = sources.evaluate(Some(11));
        assert_eq!(failed.sample.data.status, Status::Normal);
        assert_eq!(
            failed.missing_required(RequiredFields::SPEED),
            RequiredFields::SPEED
        );
        kernel.set_local_warning(!failed.missing_required(RequiredFields::SPEED).is_empty());
        platform.sample = Some(failed.sample);
        platform.now = Some(11);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_ne!(platform.pixels, normal_pixels);

        sources.observe(0, speed(12), Some(12)).unwrap();
        let recovered = sources.evaluate(Some(12));
        assert!(recovered.missing_required(RequiredFields::SPEED).is_empty());
        kernel.set_local_warning(false);
        platform.sample = Some(recovered.sample);
        platform.now = Some(12);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_eq!(platform.pixels, normal_pixels);
    }
    #[test]
    fn recovered_clock_still_delivers_a_visible_unavailable_snapshot() {
        use axia_telemetry::{
            aggregate::{Timed, Update},
            sources::{SourceTimeouts, Sources},
            Quality, Reading,
        };
        let mut sources = Sources::new(SourceTimeouts::uniform([100]));
        let speed = |at| Update {
            speed: Some(Timed {
                value: Reading::valid(42),
                captured_at_ms: at,
            }),
            ..Update::default()
        };
        sources.observe(0, speed(1), Some(1)).unwrap();
        let mut platform = TestPlatform {
            pixels: [0; 480 * 272 * 2],
            remaining: 0,
            presentations: 0,
            fail: false,
            sample: Some(sources.evaluate(Some(1)).sample),
            now: Some(1),
        };
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        kernel.run_once(&mut platform).unwrap();
        let normal = platform.pixels;
        sources.observe(0, Update::default(), None).unwrap();
        sources.observe(0, speed(2), Some(2)).unwrap();
        let failed = sources.evaluate(Some(2));
        assert!(failed.clock_error);
        assert_eq!(failed.sample.data.speed.quality, Quality::Unavailable);
        platform.sample = Some(failed.sample);
        platform.now = Some(2);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_ne!(platform.pixels, normal);
        sources.observe(0, speed(3), Some(3)).unwrap();
        let restored = sources.evaluate(Some(3));
        assert!(!restored.clock_error);
        platform.sample = Some(restored.sample);
        platform.now = Some(3);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_eq!(platform.pixels, normal);

        // A malformed source index must not mask a simultaneously lost clock.
        assert_eq!(
            sources.observe(1, Update::default(), None),
            Err(axia_telemetry::arbitrate::Error::InvalidSource)
        );
        sources.observe(0, speed(4), Some(4)).unwrap();
        let failed = sources.evaluate(Some(4));
        assert!(failed.clock_error);
        platform.sample = Some(failed.sample);
        platform.now = Some(4);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_ne!(platform.pixels, normal);
        sources.observe(0, speed(5), Some(5)).unwrap();
        platform.sample = Some(sources.evaluate(Some(5)).sample);
        platform.now = Some(5);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_eq!(platform.pixels, normal);
    }

    #[test]
    fn synthetic_nmea_fix_loss_reaches_dashboard_and_recovers() {
        use axia_telemetry::{
            aggregate::{Timed, Update},
            nmea::rmc_speed,
            sources::{SourceTimeouts, Sources},
        };
        let valid = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
        let no_fix = b"$GPRMC,123519,V,,,,,,,230394,,,N*51\r\n";
        let mut sources = Sources::new(SourceTimeouts::uniform([1_000]));
        let mut platform = TestPlatform {
            pixels: [0; 480 * 272 * 2],
            remaining: 0,
            presentations: 0,
            fail: false,
            sample: None,
            now: Some(1),
        };
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut valid_pixels = [0; 480 * 272 * 2];
        for (time, raw) in [(1, &valid[..]), (2, &no_fix[..]), (3, &valid[..])] {
            sources
                .observe(
                    0,
                    Update {
                        speed: Some(Timed {
                            value: rmc_speed(raw).unwrap(),
                            captured_at_ms: time,
                        }),
                        ..Update::default()
                    },
                    Some(time),
                )
                .unwrap();
            platform.now = Some(time);
            platform.sample = Some(sources.evaluate(Some(time)).sample);
            assert!(kernel.run_once(&mut platform).unwrap().rendered);
            match time {
                1 => valid_pixels.copy_from_slice(&platform.pixels),
                2 => assert!(platform.pixels != valid_pixels),
                3 => assert!(platform.pixels == valid_pixels),
                _ => unreachable!(),
            }
        }
    }

    impl Platform for TestPlatform {
        type PresentError = ();
        fn poll_input(&mut self) -> Option<Input> {
            if self.remaining == 0 {
                None
            } else {
                self.remaining -= 1;
                Some(Input::Next)
            }
        }
        fn take_telemetry(&mut self) -> Option<axia_telemetry::Sample> {
            self.sample.take()
        }
        fn monotonic_ms(&mut self) -> Option<u64> {
            self.now
        }
        fn framebuffer(&mut self) -> Framebuffer<'_> {
            Framebuffer::new(&mut self.pixels, 480, 272, 960, PixelFormat::Rgb565).unwrap()
        }
        fn present(&mut self) -> Result<(), ()> {
            self.presentations += 1;
            if self.fail {
                Err(())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn framebuffer_replacement_redraws_full_state_and_retries_presentation() {
        use axia_telemetry::Sample;

        struct RecordingPlatform {
            inner: TestPlatform,
            last_damage: Option<Rect>,
        }
        impl Platform for RecordingPlatform {
            type PresentError = ();
            fn poll_input(&mut self) -> Option<Input> {
                self.inner.poll_input()
            }
            fn take_telemetry(&mut self) -> Option<Sample> {
                self.inner.take_telemetry()
            }
            fn monotonic_ms(&mut self) -> Option<u64> {
                self.inner.monotonic_ms()
            }
            fn framebuffer(&mut self) -> Framebuffer<'_> {
                self.inner.framebuffer()
            }
            fn present(&mut self) -> Result<(), ()> {
                self.inner.present()
            }
            fn present_damage(&mut self, damage: Rect) -> Result<(), ()> {
                self.last_damage = Some(damage);
                self.inner.present()
            }
        }

        let mut platform = RecordingPlatform {
            inner: TestPlatform {
                pixels: [0; 480 * 272 * 2],
                remaining: 1,
                presentations: 0,
                fail: false,
                sample: Some(Sample::uniform(
                    Telemetry {
                        rpm: Reading::valid(2_000),
                        ..Telemetry::default()
                    },
                    Some(10),
                )),
                now: Some(10),
            },
            last_damage: None,
        };
        let mut kernel = Kernel::with_telemetry_timeout(Rect::new(10, 20, 400, 190), 100);
        kernel.run_once(&mut platform).unwrap();
        assert_eq!(kernel.screen(), Screen::Engine);
        assert_eq!(platform.last_damage, Some(Rect::new(0, 0, 480, 272)));
        platform.inner.now = Some(20);
        platform.inner.sample = Some(Sample::uniform(
            Telemetry {
                rpm: Reading::valid(2_500),
                ..Telemetry::default()
            },
            Some(20),
        ));
        platform.inner.fail = true;
        assert_eq!(kernel.run_once(&mut platform), Err(()));
        assert_ne!(platform.last_damage, Some(Rect::new(0, 0, 480, 272)));
        let expected = platform.inner.pixels;

        // Simulate a new uninitialized buffer after the failed presentation.
        platform.inner.pixels.fill(0xa5);
        kernel.invalidate_framebuffer();
        kernel.invalidate_framebuffer();
        assert_eq!(kernel.run_once(&mut platform), Err(()));
        assert_eq!(platform.inner.pixels, expected);
        assert_eq!(platform.last_damage, Some(Rect::new(0, 0, 480, 272)));
        assert_eq!(kernel.screen(), Screen::Engine);
        platform.inner.fail = false;
        let retry = kernel.run_once(&mut platform).unwrap();
        assert!(!retry.rendered && retry.presented);
        assert_eq!(platform.last_damage, Some(Rect::new(0, 0, 480, 272)));
        assert_eq!(retry.next_telemetry_deadline_ms, Some(120));
        assert!(!kernel.run_once(&mut platform).unwrap().presented);

        let viewport = Rect::new(15, 8, 360, 180);
        kernel.set_viewport(viewport);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        let mut reference = TestPlatform {
            pixels: [0xa5; 480 * 272 * 2],
            remaining: 1,
            presentations: 0,
            fail: false,
            sample: Some(Sample::uniform(
                Telemetry {
                    rpm: Reading::valid(2_500),
                    ..Telemetry::default()
                },
                Some(20),
            )),
            now: Some(20),
        };
        Kernel::with_telemetry_timeout(viewport, 100)
            .run_once(&mut reference)
            .unwrap();
        assert_eq!(platform.inner.pixels, reference.pixels);
    }
    struct WaitTestPlatform {
        inner: TestPlatform,
        calls: usize,
        deadline: Option<u64>,
        fail_wait: bool,
        inject_input: bool,
    }
    impl Platform for WaitTestPlatform {
        type PresentError = ();
        fn poll_input(&mut self) -> Option<Input> {
            self.inner.poll_input()
        }
        fn take_telemetry(&mut self) -> Option<axia_telemetry::Sample> {
            self.inner.take_telemetry()
        }
        fn monotonic_ms(&mut self) -> Option<u64> {
            self.inner.monotonic_ms()
        }
        fn framebuffer(&mut self) -> Framebuffer<'_> {
            self.inner.framebuffer()
        }
        fn present(&mut self) -> Result<(), ()> {
            self.inner.present()
        }
    }
    impl WaitPlatform for WaitTestPlatform {
        type WaitError = &'static str;
        fn wait_for_work(&mut self, deadline_ms: Option<u64>) -> Result<(), Self::WaitError> {
            self.calls += 1;
            self.deadline = deadline_ms;
            if self.fail_wait {
                return Err("timer unavailable");
            }
            // Model an event arriving after the iteration and before the final
            // atomic check. The next iteration must consume it.
            if self.inject_input {
                self.inner.remaining += 1;
                self.inject_input = false;
            }
            Ok(())
        }
    }
    fn wait_platform() -> WaitTestPlatform {
        WaitTestPlatform {
            inner: TestPlatform {
                pixels: [0; 480 * 272 * 2],
                remaining: 0,
                presentations: 0,
                fail: false,
                sample: None,
                now: Some(0),
            },
            calls: 0,
            deadline: None,
            fail_wait: false,
            inject_input: false,
        }
    }

    /// Clock changes on each read to exercise faults within one iteration.
    struct SequencedClock {
        inner: TestPlatform,
        readings: [Option<u64>; 4],
        index: usize,
    }
    impl Platform for SequencedClock {
        type PresentError = ();
        fn poll_input(&mut self) -> Option<Input> {
            self.inner.poll_input()
        }
        fn take_telemetry(&mut self) -> Option<axia_telemetry::Sample> {
            self.inner.take_telemetry()
        }
        fn monotonic_ms(&mut self) -> Option<u64> {
            let now = self.readings[self.index];
            self.index += 1;
            now
        }
        fn framebuffer(&mut self) -> Framebuffer<'_> {
            self.inner.framebuffer()
        }
        fn present(&mut self) -> Result<(), ()> {
            self.inner.present()
        }
    }
    fn sequenced_clock(readings: [Option<u64>; 4], fail: bool) -> SequencedClock {
        SequencedClock {
            inner: TestPlatform {
                pixels: [0; 480 * 272 * 2],
                remaining: 1,
                presentations: 0,
                fail,
                sample: None,
                now: None,
            },
            readings,
            index: 0,
        }
    }

    #[test]
    fn retry_detects_clock_regression_inside_presenting_and_deferred_iterations() {
        use presentation::{RetryDelay, RetryFault};
        let mut platform = sequenced_clock([Some(100), Some(99), Some(101), None], false);
        platform.inner.sample = Some(axia_telemetry::Sample::uniform(
            Telemetry {
                speed: Reading::valid(42),
                ..Telemetry::default()
            },
            Some(99),
        ));
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut retry = RetryDelay::new(10).unwrap();
        assert_eq!(
            kernel.run_once_with_retry(&mut platform, &mut retry),
            Err(RetryIterationError::Clock(RetryFault::ClockWentBackwards))
        );
        assert_eq!(retry.deadline(), Err(RetryFault::ClockWentBackwards));
        assert_eq!(platform.inner.presentations, 1);
        assert_eq!(kernel.screen(), Screen::Engine);

        // The screen that was actually sent must show unavailable telemetry.
        let mut reference = wait_platform();
        reference.inner.now = Some(100);
        reference.inner.remaining = 1;
        let mut expected = Kernel::new(Rect::new(0, 0, 480, 272));
        expected.run_once(&mut reference).unwrap();
        assert_eq!(platform.inner.pixels, reference.inner.pixels);

        let mut platform = sequenced_clock([Some(50), Some(49), None, None], false);
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut retry = RetryDelay::new(100).unwrap();
        retry.failed(Some(0)).unwrap();
        assert_eq!(
            kernel.run_once_with_retry(&mut platform, &mut retry),
            Err(RetryIterationError::Clock(RetryFault::ClockWentBackwards))
        );
        assert_eq!(platform.inner.presentations, 0);
        assert_eq!(kernel.screen(), Screen::Engine);
        assert!(kernel.presentation_pending());
        assert_eq!(
            kernel.pending_clock_fault(),
            Some(ClockStatus::WentBackwards)
        );
        assert_eq!(retry.deadline(), Err(RetryFault::ClockWentBackwards));
    }

    #[test]
    fn retry_preserves_mid_iteration_clock_fault_alongside_present_error() {
        use presentation::{RetryDelay, RetryFault};
        let mut platform = sequenced_clock([Some(100), None, Some(101), None], true);
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut retry = RetryDelay::new(10).unwrap();
        assert_eq!(
            kernel.run_once_with_retry(&mut platform, &mut retry),
            Err(RetryIterationError::Present {
                error: (),
                retry_fault: Some(RetryFault::ClockUnavailable)
            })
        );
        assert_eq!(platform.index, 2);
        assert_eq!(retry.deadline(), Err(RetryFault::ClockUnavailable));
        assert_eq!(kernel.pending_clock_fault(), Some(ClockStatus::Unavailable));
        assert!(kernel.presentation_pending());

        let mut platform = sequenced_clock([Some(100), Some(105), Some(104), None], true);
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut retry = RetryDelay::new(10).unwrap();
        assert_eq!(
            kernel.run_once_with_retry(&mut platform, &mut retry),
            Err(RetryIterationError::Present {
                error: (),
                retry_fault: Some(RetryFault::ClockWentBackwards)
            })
        );
        assert_eq!(retry.deadline(), Err(RetryFault::ClockWentBackwards));
    }

    #[test]
    fn new_retry_policy_inherits_kernel_clock_high_water() {
        use presentation::{RetryDelay, RetryFault};
        let mut platform = wait_platform();
        platform.inner.now = Some(200);
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        kernel.run_once(&mut platform).unwrap();
        // The second reading has already recovered; the first must not vanish.
        let mut platform = sequenced_clock([Some(100), Some(201), None, None], false);
        let mut retry = RetryDelay::new(10).unwrap();
        assert_eq!(
            kernel.run_once_with_retry(&mut platform, &mut retry),
            Err(RetryIterationError::Clock(RetryFault::ClockWentBackwards))
        );
        assert_eq!(retry.deadline(), Err(RetryFault::ClockWentBackwards));
    }

    #[test]
    fn retry_precheck_updates_kernel_high_water_even_if_next_read_fails() {
        use presentation::{RetryDelay, RetryFault};
        for (second, fault) in [
            (Some(150), RetryFault::ClockWentBackwards),
            (None, RetryFault::ClockUnavailable),
        ] {
            let mut platform = sequenced_clock([Some(200), second, None, None], false);
            let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
            let mut retry = RetryDelay::new(10).unwrap();
            assert_eq!(
                kernel.run_once_with_retry(&mut platform, &mut retry),
                Err(RetryIterationError::Clock(fault))
            );
            assert_eq!(kernel.last_now_ms, Some(200));

            // Replacing the policy does not create a new kernel clock epoch.
            let mut replacement = RetryDelay::new(10).unwrap();
            platform.index = 0;
            platform.readings = [Some(175), Some(201), None, None];
            assert_eq!(
                kernel.run_once_with_retry(&mut platform, &mut replacement),
                Err(RetryIterationError::Clock(RetryFault::ClockWentBackwards))
            );
            assert_eq!(kernel.last_now_ms, Some(200));
        }
    }

    #[test]
    fn early_retry_clock_fault_is_retained_until_unavailable_snapshot_is_presented() {
        use axia_telemetry::Sample;
        use presentation::{RetryDelay, RetryFault};
        let mut platform = wait_platform();
        platform.inner.now = Some(100);
        let sample = Telemetry {
            speed: Reading::valid(42),
            ..Telemetry::default()
        };
        platform.inner.sample = Some(Sample::uniform(sample, Some(100)));
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        assert!(kernel.run_once(&mut platform).unwrap().presented);
        let valid = platform.inner.pixels;

        platform.inner.now = None;
        platform.inner.remaining = 1;
        let mut retry = RetryDelay::new(10).unwrap();
        assert_eq!(
            kernel.run_once_with_retry(&mut platform, &mut retry),
            Err(RetryIterationError::Clock(RetryFault::ClockUnavailable))
        );
        assert_eq!(kernel.pending_clock_fault(), Some(ClockStatus::Unavailable));
        assert_eq!(platform.inner.remaining, 1); // The first read returned early.
        platform.inner.remaining = 0;
        platform.inner.now = Some(101);
        platform.inner.sample = Some(Sample::uniform(sample, Some(101)));
        let unavailable = kernel.run_once(&mut platform).unwrap();
        assert_eq!(unavailable.clock_status, ClockStatus::Unavailable);
        assert!(unavailable.presented);
        assert_ne!(platform.inner.pixels, valid);
        assert_eq!(kernel.pending_clock_fault(), None);

        platform.inner.now = Some(102);
        platform.inner.sample = Some(Sample::uniform(sample, Some(102)));
        assert_eq!(
            kernel.run_once(&mut platform).unwrap().clock_status,
            ClockStatus::Available
        );
        assert_eq!(platform.inner.pixels, valid);
    }

    #[test]
    fn external_clock_fault_survives_presentation_failure_and_preserves_first_cause() {
        use axia_telemetry::Sample;
        let mut platform = wait_platform();
        let sample = Telemetry {
            speed: Reading::valid(42),
            ..Telemetry::default()
        };
        platform.inner.sample = Some(Sample::uniform(sample, Some(0)));
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        kernel.run_once(&mut platform).unwrap();
        let valid = platform.inner.pixels;
        kernel.report_clock_fault(ClockFault::WentBackwards);
        kernel.report_clock_fault(ClockFault::Unavailable);
        platform.inner.now = Some(1);
        platform.inner.sample = Some(Sample::uniform(sample, Some(1)));
        platform.inner.fail = true;
        assert_eq!(kernel.run_once(&mut platform), Err(()));
        assert_eq!(
            kernel.pending_clock_fault(),
            Some(ClockStatus::WentBackwards)
        );
        platform.inner.fail = false;
        platform.inner.now = Some(2);
        platform.inner.sample = Some(Sample::uniform(sample, Some(2)));
        let fault = kernel.run_once(&mut platform).unwrap();
        assert_eq!(fault.clock_status, ClockStatus::WentBackwards);
        assert!(fault.presented);
        assert_ne!(platform.inner.pixels, valid);
        assert_eq!(kernel.pending_clock_fault(), None);
        platform.inner.now = Some(3);
        platform.inner.sample = Some(Sample::uniform(sample, Some(3)));
        assert_eq!(
            kernel.run_once(&mut platform).unwrap().clock_status,
            ClockStatus::Available
        );
        assert_eq!(platform.inner.pixels, valid);
    }

    #[test]
    fn post_presentation_clock_fault_is_retained_and_valid_sample_updates_high_water() {
        use presentation::{RetryDelay, RetryFault};
        let mut platform = sequenced_clock([Some(100), Some(101), None, None], true);
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut retry = RetryDelay::new(10).unwrap();
        assert_eq!(
            kernel.run_once_with_retry(&mut platform, &mut retry),
            Err(RetryIterationError::Present {
                error: (),
                retry_fault: Some(RetryFault::ClockUnavailable)
            })
        );
        assert_eq!(kernel.pending_clock_fault(), Some(ClockStatus::Unavailable));
        platform.index = 0;
        platform.readings = [Some(102), None, None, None];
        platform.inner.fail = false;
        let recovered = kernel.run_once(&mut platform).unwrap();
        assert_eq!(recovered.clock_status, ClockStatus::Unavailable);
        assert!(recovered.presented);

        let mut platform = sequenced_clock([Some(100), Some(101), Some(200), None], true);
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut retry = RetryDelay::new(10).unwrap();
        assert_eq!(
            kernel.run_once_with_retry(&mut platform, &mut retry),
            Err(RetryIterationError::Present {
                error: (),
                retry_fault: None
            })
        );
        assert_eq!(retry.deadline(), Ok(Some(210)));
        platform.index = 0;
        platform.readings = [Some(150), None, None, None];
        platform.inner.fail = false;
        assert_eq!(
            kernel.run_once(&mut platform).unwrap().clock_status,
            ClockStatus::WentBackwards
        );

        let mut platform = sequenced_clock([Some(100), Some(101), Some(u64::MAX - 5), None], true);
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut retry = RetryDelay::new(10).unwrap();
        assert_eq!(
            kernel.run_once_with_retry(&mut platform, &mut retry),
            Err(RetryIterationError::Present {
                error: (),
                retry_fault: Some(RetryFault::DeadlineOverflow)
            })
        );
        // Overflow is not itself a clock fault, but the last valid time remains
        // the kernel high-water mark even when no retry deadline fits.
        assert_eq!(kernel.pending_clock_fault(), None);
        platform.index = 0;
        platform.readings = [Some(u64::MAX - 6), None, None, None];
        platform.inner.fail = false;
        assert_eq!(
            kernel.run_once(&mut platform).unwrap().clock_status,
            ClockStatus::WentBackwards
        );
    }

    #[test]
    fn coordinated_retry_combines_deadlines_and_keeps_processing_work() {
        use axia_telemetry::Sample;
        let mut platform = wait_platform();
        platform.inner.fail = true;
        platform.inner.sample = Some(Sample::uniform(
            Telemetry {
                speed: Reading::valid(42),
                ..Telemetry::default()
            },
            Some(0),
        ));
        let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 0, 480, 272), 40);
        let mut retry = presentation::RetryDelay::new(100).unwrap();
        assert_eq!(
            kernel.drive_once_with_retry_until(&mut platform, &mut retry, Some(60)),
            Err(RetryDriveError::Iteration(RetryIterationError::Present {
                error: (),
                retry_fault: None
            }))
        );
        assert_eq!(platform.calls, 0);
        assert_eq!(retry.deadline(), Ok(Some(100)));
        platform.inner.remaining = 33;
        platform.inner.now = Some(10);
        let backlog = kernel
            .drive_once_with_retry_until(&mut platform, &mut retry, Some(60))
            .unwrap();
        assert_eq!(backlog.iteration.inputs, 32);
        assert!(!backlog.waited && !backlog.iteration.presented);
        let next = kernel
            .drive_once_with_retry_until(&mut platform, &mut retry, Some(60))
            .unwrap();
        assert_eq!(next.iteration.inputs, 1);
        assert!(next.waited);
        assert_eq!(platform.deadline, Some(40));
        platform.inner.now = Some(40);
        let expired = kernel
            .drive_once_with_retry_until(&mut platform, &mut retry, Some(60))
            .unwrap();
        assert!(!expired.iteration.presented);
        assert_eq!(platform.deadline, Some(60));
        platform.inner.now = Some(60);
        platform.fail_wait = true;
        assert_eq!(
            kernel.drive_once_with_retry_until(&mut platform, &mut retry, None),
            Err(RetryDriveError::Wait("timer unavailable"))
        );
        assert!(kernel.presentation_pending());
        assert_eq!(platform.deadline, Some(100));
        platform.fail_wait = false;
        platform.inner.fail = false;
        platform.inner.now = Some(100);
        let recovered = kernel
            .drive_once_with_retry_until(&mut platform, &mut retry, Some(200))
            .unwrap();
        assert!(recovered.iteration.presented && recovered.waited);
        assert_eq!(platform.deadline, Some(200));
        assert_eq!(retry.deadline(), Ok(None));
        assert!(!kernel.presentation_pending());
    }

    #[test]
    fn coordinated_retry_preserves_presentation_and_scheduling_errors() {
        let mut platform = wait_platform();
        platform.inner.now = Some(u64::MAX - 5);
        platform.inner.fail = true;
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut retry = presentation::RetryDelay::new(10).unwrap();
        assert_eq!(
            kernel.drive_once_with_retry_until(&mut platform, &mut retry, None),
            Err(RetryDriveError::Iteration(RetryIterationError::Present {
                error: (),
                retry_fault: Some(presentation::RetryFault::DeadlineOverflow)
            }))
        );
        assert!(kernel.presentation_pending());
        assert_eq!(
            kernel.drive_once_with_retry_until(&mut platform, &mut retry, None),
            Err(RetryDriveError::Iteration(RetryIterationError::Clock(
                presentation::RetryFault::DeadlineOverflow
            )))
        );
        assert_eq!(platform.calls, 0);
        platform.inner.remaining = 1;
        assert_eq!(kernel.run_once_deferred(&mut platform).inputs, 1);
        assert!(kernel.presentation_pending());
    }

    #[test]
    fn deferred_presentation_processes_work_and_waits_for_retry_or_expiry() {
        use axia_telemetry::Sample;
        use presentation::RetryDelay;
        let mut platform = wait_platform();
        platform.inner.remaining = 33;
        platform.inner.sample = Some(Sample::uniform(
            Telemetry {
                speed: Reading::valid(40),
                ..Telemetry::default()
            },
            Some(0),
        ));
        platform.inner.fail = true;
        let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 0, 480, 272), 50);
        let mut retry = RetryDelay::new(100).unwrap();
        assert_eq!(
            kernel.drive_once(&mut platform),
            Err(DriveError::Present(()))
        );
        assert!(kernel.presentation_pending());
        retry.failed(Some(0)).unwrap();
        assert_eq!(platform.inner.presentations, 1);
        platform.inner.now = Some(10);
        platform.inner.sample = Some(Sample::uniform(
            Telemetry {
                speed: Reading::valid(42),
                ..Telemetry::default()
            },
            Some(10),
        ));
        assert!(!retry.ready(Some(10)).unwrap());
        let deferred = kernel
            .drive_once_deferred_until(&mut platform, retry.deadline().unwrap())
            .unwrap();
        assert_eq!(deferred.iteration.inputs, 1);
        assert!(deferred.iteration.received_telemetry && deferred.iteration.rendered);
        assert!(!deferred.iteration.presented && deferred.waited);
        assert_eq!(platform.inner.presentations, 1);
        assert_eq!(platform.deadline, Some(60));
        assert!(kernel.presentation_pending());

        platform.inner.now = Some(60);
        let expired = kernel
            .drive_once_deferred_until(&mut platform, retry.deadline().unwrap())
            .unwrap();
        assert!(expired.iteration.rendered && !expired.iteration.presented);
        assert_eq!(platform.deadline, Some(100));
        platform.inner.now = Some(100);
        assert!(retry.ready(Some(100)).unwrap());
        assert_eq!(kernel.run_once(&mut platform), Err(()));
        retry.failed(Some(100)).unwrap();
        assert_eq!(retry.deadline(), Ok(Some(200)));
        platform.inner.now = Some(200);
        platform.inner.fail = false;
        assert!(retry.ready(Some(200)).unwrap());
        let recovered = kernel.run_once(&mut platform).unwrap();
        assert!(recovered.presented);
        retry.succeeded();
        assert!(!kernel.presentation_pending());
        assert_eq!(retry.deadline(), Ok(None));
        assert_eq!(kernel.diagnostics().presentation_errors, 2);
        assert_eq!(kernel.diagnostics().inputs, 33);
    }

    #[test]
    fn deferred_presentation_retains_clock_fault_until_frame_is_presented() {
        use axia_telemetry::Sample;
        let mut platform = wait_platform();
        platform.inner.sample = Some(Sample::uniform(
            Telemetry {
                speed: Reading::valid(40),
                ..Telemetry::default()
            },
            Some(0),
        ));
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        kernel.run_once(&mut platform).unwrap();
        platform.inner.now = None;
        let lost = kernel.run_once_deferred(&mut platform);
        assert_eq!(lost.clock_status, ClockStatus::Unavailable);
        assert!(kernel.presentation_pending());
        platform.inner.now = Some(1);
        platform.inner.sample = Some(Sample::uniform(
            Telemetry {
                speed: Reading::valid(41),
                ..Telemetry::default()
            },
            Some(1),
        ));
        let deferred = kernel
            .drive_once_deferred_until(&mut platform, Some(100))
            .unwrap();
        assert_eq!(deferred.iteration.clock_status, ClockStatus::Unavailable);
        assert!(!deferred.waited);
        assert_eq!(kernel.pending_clock_fault(), Some(ClockStatus::Unavailable));
        let visible = kernel.run_once(&mut platform).unwrap();
        assert_eq!(visible.clock_status, ClockStatus::Unavailable);
        assert!(visible.presented);
        assert_eq!(kernel.pending_clock_fault(), None);
        assert_eq!(
            kernel.run_once(&mut platform).unwrap().clock_status,
            ClockStatus::Available
        );
    }

    #[test]
    fn deferred_pending_frame_does_not_wait_without_external_deadline() {
        let mut platform = wait_platform();
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let first = kernel
            .drive_once_deferred_until(&mut platform, None)
            .unwrap();
        assert!(first.iteration.rendered && kernel.presentation_pending());
        assert!(!first.waited);
        assert_eq!(platform.calls, 0);
        let scheduled = kernel
            .drive_once_deferred_until(&mut platform, Some(25))
            .unwrap();
        assert!(scheduled.waited);
        assert_eq!(platform.deadline, Some(25));
    }

    #[test]
    fn deferred_wait_drains_input_backlog_before_waiting() {
        let mut platform = wait_platform();
        platform.inner.remaining = 33;
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let first = kernel
            .drive_once_deferred_until(&mut platform, Some(25))
            .unwrap();
        assert_eq!(first.iteration.inputs, 32);
        assert!(!first.waited);
        assert_eq!(platform.calls, 0);
        let second = kernel
            .drive_once_deferred_until(&mut platform, Some(25))
            .unwrap();
        assert_eq!(second.iteration.inputs, 1);
        assert!(second.waited && kernel.presentation_pending());
        assert_eq!(platform.deadline, Some(25));
    }

    #[test]
    fn drive_skips_wait_for_backlog_and_delivers_events_at_wait_boundary() {
        let mut platform = wait_platform();
        platform.inner.remaining = 33;
        platform.inject_input = true;
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let first = kernel.drive_once(&mut platform).unwrap();
        assert_eq!(first.iteration.inputs, 32);
        assert!(!first.waited);
        assert_eq!(platform.calls, 0);
        let second = kernel.drive_once(&mut platform).unwrap();
        assert_eq!(second.iteration.inputs, 1);
        assert!(second.waited);
        let third = kernel.drive_once(&mut platform).unwrap();
        assert_eq!(third.iteration.inputs, 1);
    }

    #[test]
    fn failed_clock_is_reported_and_never_enters_wait() {
        let mut platform = wait_platform();
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        platform.inner.now = Some(10);
        let healthy = kernel.drive_once(&mut platform).unwrap();
        assert_eq!(healthy.iteration.clock_status, ClockStatus::Available);
        assert!(healthy.waited);
        let calls = platform.calls;

        platform.inner.now = None;
        platform.inner.remaining = 1;
        let unavailable = kernel.drive_once_until(&mut platform, Some(100)).unwrap();
        assert_eq!(unavailable.iteration.clock_status, ClockStatus::Unavailable);
        assert_eq!(unavailable.iteration.inputs, 1);
        assert!(!unavailable.waited);
        assert_eq!(platform.calls, calls);

        platform.inner.now = Some(9);
        let backwards = kernel.drive_once(&mut platform).unwrap();
        assert_eq!(backwards.iteration.clock_status, ClockStatus::WentBackwards);
        assert!(!backwards.waited);
        assert_eq!(platform.calls, calls);

        platform.inner.now = Some(10);
        let recovered = kernel.drive_once(&mut platform).unwrap();
        assert_eq!(recovered.iteration.clock_status, ClockStatus::Available);
        assert!(recovered.waited);
        assert_eq!(platform.calls, calls + 1);
    }

    #[test]
    fn clock_failure_survives_failed_presentations_and_later_samples() {
        use axia_telemetry::Sample;
        for (bad_now, expected) in [
            (None, ClockStatus::Unavailable),
            (Some(9), ClockStatus::WentBackwards),
        ] {
            let mut platform = wait_platform();
            let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 0, 480, 272), 100);
            let sample = |time| {
                Sample::uniform(
                    Telemetry {
                        speed: Reading::valid(42),
                        ..Telemetry::default()
                    },
                    Some(time),
                )
            };
            platform.inner.now = Some(10);
            platform.inner.sample = Some(sample(10));
            kernel.run_once(&mut platform).unwrap();
            let normal = platform.inner.pixels;
            platform.inner.now = bad_now;
            platform.inner.fail = true;
            assert_eq!(
                kernel.drive_once(&mut platform),
                Err(DriveError::Present(()))
            );
            assert_eq!(kernel.pending_clock_fault(), Some(expected));
            assert_eq!(platform.calls, 0);
            // Another error after clock recovery must not erase the failure.
            platform.inner.now = Some(11);
            platform.inner.sample = Some(sample(11));
            assert_eq!(
                kernel.drive_once(&mut platform),
                Err(DriveError::Present(()))
            );
            assert_eq!(kernel.pending_clock_fault(), Some(expected));
            assert_eq!(platform.calls, 0);
            platform.inner.fail = false;
            let report = kernel.drive_once(&mut platform).unwrap();
            assert_eq!(report.iteration.clock_status, expected);
            assert_eq!(kernel.pending_clock_fault(), None);
            assert_eq!(report.iteration.next_telemetry_deadline_ms, None);
            assert!(report.iteration.presented);
            assert!(!report.waited);
            assert!(platform.inner.pixels != normal);
            platform.inner.now = Some(12);
            platform.inner.sample = Some(sample(12));
            let recovered = kernel.drive_once(&mut platform).unwrap();
            assert_eq!(recovered.iteration.clock_status, ClockStatus::Available);
            assert!(recovered.waited);
            assert!(platform.inner.pixels == normal);
        }
    }

    #[test]
    fn coordinated_new_epoch_can_clear_a_fault_without_a_working_display() {
        let mut platform = wait_platform();
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        platform.inner.now = Some(10);
        kernel.run_once(&mut platform).unwrap();
        platform.inner.now = None;
        platform.inner.fail = true;
        // Trigger presentation on a clock failure even though the initial
        // telemetry was already unavailable.
        platform.inner.remaining = 1;
        assert_eq!(kernel.run_once(&mut platform), Err(()));
        assert_eq!(kernel.pending_clock_fault(), Some(ClockStatus::Unavailable));
        kernel.begin_clock_epoch();
        assert_eq!(kernel.pending_clock_fault(), None);
        platform.inner.now = Some(1);
        platform.inner.fail = false;
        let recovered = kernel.run_once(&mut platform).unwrap();
        assert_eq!(recovered.clock_status, ClockStatus::Available);
        assert!(recovered.presented);
        assert_eq!(kernel.screen(), Screen::Engine);
    }

    #[test]
    fn explicit_clock_epoch_recovery_preserves_navigation_and_clears_telemetry() {
        use axia_telemetry::Sample;
        let mut platform = wait_platform();
        let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 0, 480, 272), 50);
        platform.inner.now = Some(100);
        platform.inner.remaining = 1;
        platform.inner.sample = Some(Sample::uniform(
            Telemetry {
                rpm: Reading::valid(2_400),
                ..Telemetry::default()
            },
            Some(100),
        ));
        let initial = kernel.drive_once(&mut platform).unwrap();
        assert_eq!(initial.iteration.next_telemetry_deadline_ms, Some(150));
        assert_eq!(kernel.screen(), Screen::Engine);
        let with_data = platform.inner.pixels;

        platform.inner.now = Some(1);
        let bad_clock = kernel.drive_once(&mut platform).unwrap();
        assert_eq!(bad_clock.iteration.clock_status, ClockStatus::WentBackwards);
        assert!(!bad_clock.waited);
        // The platform has discarded old-epoch input and coordinated the
        // other consumers before explicitly adopting the replacement epoch.
        kernel.begin_clock_epoch();
        let recovered = kernel.drive_once(&mut platform).unwrap();
        assert_eq!(recovered.iteration.clock_status, ClockStatus::Available);
        assert_eq!(recovered.iteration.next_telemetry_deadline_ms, None);
        assert!(recovered.waited);
        assert_eq!(kernel.screen(), Screen::Engine);
        assert_ne!(platform.inner.pixels, with_data);

        platform.inner.sample = Some(Sample::uniform(
            Telemetry {
                rpm: Reading::valid(2_400),
                ..Telemetry::default()
            },
            Some(2),
        ));
        platform.inner.now = Some(2);
        let fresh = kernel.drive_once(&mut platform).unwrap();
        assert_eq!(fresh.iteration.next_telemetry_deadline_ms, Some(52));
        assert_eq!(platform.inner.pixels, with_data);
    }

    #[test]
    fn coordinated_epoch_recovery_restarts_sources_timers_trip_and_supervisor() {
        use axia_telemetry::{
            aggregate::{Timed, Update},
            sources::{SourceTimeouts, Sources},
            trip::{Trip, TripError},
            Quality,
        };
        let speed = |at| Update {
            speed: Some(Timed {
                value: Reading::valid(60),
                captured_at_ms: at,
            }),
            ..Update::default()
        };
        let mut platform = wait_platform();
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut sources = Sources::new(SourceTimeouts::uniform([5_000]));
        let mut trip = Trip::new(2_000);
        let mut timers = timers::Timers::<1>::new();
        timers.arm(0, 3_000, None).unwrap();
        let mut supervisor = watchdog::Supervisor::new(1_000, [5_000]).unwrap();
        sources.observe(0, speed(1_000), Some(1_000)).unwrap();
        trip.observe(1_000, sources.evaluate(Some(1_000)).sample.data.speed)
            .unwrap();
        sources.observe(0, speed(2_000), Some(2_000)).unwrap();
        let old = sources.evaluate(Some(2_000));
        trip.observe(2_000, old.sample.data.speed).unwrap();
        let measured = trip.snapshot().distance_mm;
        assert!(measured > 0);
        supervisor.report(0, Some(2_000)).unwrap();
        assert!(supervisor.take_permit(Some(2_000)).unwrap());
        assert_eq!(timers.poll(2_000), Ok(None));
        platform.inner.now = Some(2_000);
        platform.inner.sample = Some(old.sample);
        kernel.run_once(&mut platform).unwrap();

        platform.inner.now = Some(10);
        assert_eq!(
            kernel.run_once(&mut platform).unwrap().clock_status,
            ClockStatus::WentBackwards
        );
        sources.observe(0, Update::default(), Some(10)).unwrap();
        assert_eq!(
            trip.observe(10, Reading::valid(60)),
            Err(TripError::ClockWentBackwards)
        );
        assert_eq!(timers.poll(10), Err(timers::TimerError::ClockWentBackwards));
        assert_eq!(
            supervisor.status(Some(10)),
            Err(watchdog::Fault::ClockWentBackwards)
        );

        // The producer is stopped and its old-epoch queue is discarded before
        // the owner resets each independent consumer to the new trusted epoch.
        platform.inner.sample = None;
        sources.begin_clock_epoch();
        trip.mark_clock_discontinuity();
        timers = timers::Timers::new();
        timers.arm(0, 510, None).unwrap();
        supervisor = watchdog::Supervisor::new(10, [5_000]).unwrap();
        kernel.begin_clock_epoch();
        let empty = sources.evaluate(Some(10));
        assert!(!empty.clock_error);
        assert_eq!(empty.sample.data.speed.quality, Quality::Unavailable);
        platform.inner.sample = Some(empty.sample);
        let recovered = kernel
            .drive_once_until(&mut platform, timers.next_deadline().unwrap())
            .unwrap();
        assert_eq!(recovered.iteration.clock_status, ClockStatus::Available);
        assert_eq!(platform.deadline, Some(510));
        assert_eq!(trip.snapshot().distance_mm, measured);
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
        assert_eq!(trip.metrics().elapsed_seconds.quality, Quality::Stale);
        assert!(!supervisor.take_permit(Some(10)).unwrap());

        sources.observe(0, speed(11), Some(11)).unwrap();
        let new = sources.evaluate(Some(11));
        trip.observe(11, new.sample.data.speed).unwrap();
        assert_eq!(trip.snapshot().distance_mm, measured);
        platform.inner.now = Some(11);
        platform.inner.sample = Some(new.sample);
        assert_eq!(
            kernel
                .run_once(&mut platform)
                .unwrap()
                .next_telemetry_deadline_ms,
            Some(5_011)
        );
        supervisor.report(0, Some(11)).unwrap();
        assert!(supervisor.take_permit(Some(11)).unwrap());
        assert_eq!(timers.poll(510).unwrap().unwrap().slot, 0);
    }

    #[test]
    fn drive_passes_deadline_and_preserves_present_retry_on_error() {
        use axia_telemetry::Sample;
        let mut platform = wait_platform();
        platform.inner.sample = Some(Sample::uniform(
            Telemetry {
                speed: Reading::valid(42),
                ..Telemetry::default()
            },
            Some(0),
        ));
        platform.inner.fail = true;
        let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 0, 480, 272), 1000);
        assert_eq!(
            kernel.drive_once(&mut platform),
            Err(DriveError::Present(()))
        );
        assert_eq!(platform.calls, 0);
        platform.inner.fail = false;
        let retry = kernel.drive_once(&mut platform).unwrap();
        assert!(retry.iteration.presented && retry.waited);
        assert_eq!(platform.deadline, Some(1000));
        platform.inner.now = Some(1000);
        let expiry = kernel.drive_once(&mut platform).unwrap();
        assert!(expiry.iteration.rendered && expiry.iteration.presented);
        assert_eq!(platform.deadline, None);
        platform.fail_wait = true;
        assert_eq!(
            kernel.drive_once(&mut platform),
            Err(DriveError::Wait("timer unavailable"))
        );
    }

    #[test]
    fn drive_waits_for_earliest_external_or_telemetry_deadline() {
        use axia_telemetry::Sample;
        let mut platform = wait_platform();
        platform.inner.sample = Some(Sample::uniform(
            Telemetry {
                speed: Reading::valid(42),
                ..Telemetry::default()
            },
            Some(0),
        ));
        let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 0, 480, 272), 1000);
        let mut timers = timers::Timers::<1>::new();
        timers.arm(0, 500, None).unwrap();
        kernel
            .drive_once_until(&mut platform, timers.next_deadline().unwrap())
            .unwrap();
        assert_eq!(platform.deadline, Some(500));
        platform.inner.now = Some(500);
        assert_eq!(timers.poll(500).unwrap().unwrap().slot, 0);
        kernel
            .drive_once_until(&mut platform, timers.next_deadline().unwrap())
            .unwrap();
        assert_eq!(platform.deadline, Some(1000));
        timers.arm(0, 1500, None).unwrap();
        kernel
            .drive_once_until(&mut platform, timers.next_deadline().unwrap())
            .unwrap();
        assert_eq!(platform.deadline, Some(1000));
        platform.inner.now = Some(1000);
        kernel
            .drive_once_until(&mut platform, timers.next_deadline().unwrap())
            .unwrap();
        assert_eq!(platform.deadline, Some(1500));
        platform.inner.remaining = 32;
        let calls = platform.calls;
        assert!(
            !kernel
                .drive_once_until(&mut platform, Some(1000))
                .unwrap()
                .waited
        );
        assert_eq!(platform.calls, calls);
    }
    #[test]
    fn timer_clock_failure_prevents_indefinite_wait_until_explicit_recovery() {
        let mut platform = wait_platform();
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut timers = timers::Timers::<1>::new();
        timers.arm(0, 100, None).unwrap();
        assert_eq!(timers.poll(10), Ok(None));
        assert_eq!(timers.poll(9), Err(timers::TimerError::ClockWentBackwards));
        let result = timers
            .next_deadline()
            .map(|deadline| kernel.drive_once_until(&mut platform, deadline));
        assert_eq!(result, Err(timers::TimerError::ClockWentBackwards));
        assert_eq!(platform.calls, 0);
        let mut replacement = timers::Timers::<1>::new();
        replacement.arm(0, 20, None).unwrap();
        kernel
            .drive_once_until(&mut platform, replacement.next_deadline().unwrap())
            .unwrap();
        assert_eq!(platform.deadline, Some(20));
        assert_eq!(platform.calls, 1);
    }

    #[test]
    fn drive_does_not_schedule_an_unrepresentable_telemetry_deadline() {
        use axia_telemetry::Sample;
        let mut platform = wait_platform();
        platform.inner.now = Some(u64::MAX - 5);
        platform.inner.sample = Some(Sample::uniform(
            Telemetry {
                speed: Reading::valid(42),
                ..Telemetry::default()
            },
            platform.inner.now,
        ));
        let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 0, 480, 272), 10);
        let first = kernel
            .drive_once_until(&mut platform, Some(u64::MAX))
            .unwrap();
        assert_eq!(first.iteration.next_telemetry_deadline_ms, None);
        assert_eq!(platform.deadline, Some(u64::MAX));
        platform.inner.now = Some(u64::MAX);
        let last = kernel.drive_once(&mut platform).unwrap();
        assert_eq!(last.iteration.next_telemetry_deadline_ms, None);
        assert_eq!(platform.deadline, None);
        assert!(!last.iteration.rendered);
        platform.inner.now = None;
        let unavailable = kernel.drive_once(&mut platform).unwrap();
        assert!(unavailable.iteration.rendered);
        assert_eq!(unavailable.iteration.clock_status, ClockStatus::Unavailable);
        assert!(!unavailable.waited);
    }

    #[test]
    fn supervisor_deadline_wakes_idle_kernel_and_expiry_prevents_feed() {
        use watchdog::{Fault, Supervisor};
        let mut platform = wait_platform();
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut supervisor = Supervisor::new(0, [100, 200]).unwrap();
        supervisor.report(0, Some(0)).unwrap();
        supervisor.report(1, Some(0)).unwrap();
        assert_eq!(supervisor.take_permit(Some(0)), Ok(true));
        supervisor.report(1, Some(50)).unwrap();
        platform.inner.now = Some(50);
        kernel
            .drive_once_until(&mut platform, Some(supervisor.next_deadline().unwrap()))
            .unwrap();
        assert_eq!(platform.deadline, Some(100));
        platform.inner.now = Some(100);
        assert_eq!(
            supervisor.take_permit(platform.monotonic_ms()),
            Err(Fault::Expired { participant: 0 })
        );
        assert_eq!(
            supervisor.report(0, Some(100)),
            Err(watchdog::Error::Fault(Fault::Expired { participant: 0 }))
        );
        let calls = platform.calls;
        let result = supervisor
            .next_deadline()
            .map(|deadline| kernel.drive_once_until(&mut platform, Some(deadline)));
        assert_eq!(result, Err(Fault::Expired { participant: 0 }));
        assert_eq!(platform.calls, calls);
    }

    #[test]
    fn diagnostics_record_backlog_failures_retries_and_waits() {
        use axia_telemetry::Sample;
        let mut platform = wait_platform();
        platform.inner.remaining = 33;
        platform.inner.sample = Some(Sample::uniform(Telemetry::default(), Some(0)));
        platform.inner.fail = true;
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        assert_eq!(
            kernel.drive_once(&mut platform),
            Err(DriveError::Present(()))
        );
        assert_eq!(kernel.diagnostics().input_limit_hits, 1);
        assert_eq!(kernel.diagnostics().presentation_errors, 1);
        assert_eq!(kernel.diagnostics().wait_calls, 0);
        platform.inner.fail = false;
        kernel.drive_once(&mut platform).unwrap();
        platform.fail_wait = true;
        assert_eq!(
            kernel.drive_once(&mut platform),
            Err(DriveError::Wait("timer unavailable"))
        );
        assert_eq!(
            kernel.diagnostics(),
            Diagnostics {
                iterations: 3,
                inputs: 33,
                input_limit_hits: 1,
                telemetry_samples: 1,
                renders: 2,
                presentations: 1,
                presentation_errors: 1,
                wait_calls: 2,
                wait_errors: 1,
            }
        );
        kernel.reset_diagnostics();
        assert_eq!(kernel.diagnostics(), Diagnostics::default());
        platform.fail_wait = false;
        let idle = kernel.drive_once(&mut platform).unwrap();
        assert!(!idle.iteration.rendered && !idle.iteration.presented);
        assert_eq!(kernel.diagnostics().iterations, 1);
        assert_eq!(kernel.diagnostics().wait_calls, 1);
    }

    #[test]
    fn diagnostics_saturate_instead_of_wrapping() {
        let mut platform = wait_platform();
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        kernel.diagnostics.iterations = u32::MAX;
        kernel.diagnostics.inputs = u32::MAX;
        kernel.diagnostics.renders = u32::MAX;
        kernel.diagnostics.presentations = u32::MAX;
        kernel.diagnostics.wait_calls = u32::MAX;
        platform.inner.remaining = 1;
        kernel.drive_once(&mut platform).unwrap();
        assert_eq!(kernel.diagnostics().iterations, u32::MAX);
        assert_eq!(kernel.diagnostics().inputs, u32::MAX);
        assert_eq!(kernel.diagnostics().renders, u32::MAX);
        assert_eq!(kernel.diagnostics().presentations, u32::MAX);
        assert_eq!(kernel.diagnostics().wait_calls, u32::MAX);
    }
    #[test]
    fn platform_iteration_bounds_input_and_retries_failed_presentation() {
        let mut platform = TestPlatform {
            pixels: [0; 480 * 272 * 2],
            remaining: 33,
            presentations: 0,
            fail: true,
            sample: None,
            now: Some(0),
        };
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        assert_eq!(kernel.run_once(&mut platform), Err(()));
        assert_eq!(platform.remaining, 1);
        assert_eq!(kernel.screen(), Screen::Trip);
        platform.fail = false;
        let result = kernel.run_once(&mut platform).unwrap();
        assert_eq!(result.inputs, 1);
        assert!(result.presented);
        assert!(!result.more_input_possible);
        assert_eq!(kernel.screen(), Screen::Home);
        assert_eq!(platform.presentations, 2);
        let idle = kernel.run_once(&mut platform).unwrap();
        assert!(!idle.rendered && !idle.presented);
        assert_eq!(platform.presentations, 2);
        platform.fail = true;
        platform.remaining = 1;
        assert_eq!(kernel.run_once(&mut platform), Err(()));
        platform.fail = false;
        let retry = kernel.run_once(&mut platform).unwrap();
        assert!(!retry.rendered && retry.presented);
    }
    #[test]
    fn expired_telemetry_redraws_once_and_exposes_wakeup_deadline() {
        use axia_telemetry::{Quality, Sample, Status};
        let sample = Telemetry {
            speed: Reading::valid(82),
            status: Status::Normal,
            clock_quality: Quality::Valid,
            ..Telemetry::default()
        };
        let mut platform = TestPlatform {
            pixels: [0; 480 * 272 * 2],
            remaining: 0,
            presentations: 0,
            fail: false,
            sample: Some(Sample {
                data: sample,
                captured_at_ms: axia_telemetry::CaptureTimes::uniform(Some(100)),
            }),
            now: Some(100),
        };
        let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 0, 480, 272), 5000);
        let first = kernel.run_once(&mut platform).unwrap();
        assert_eq!(first.next_telemetry_deadline_ms, Some(5100));
        assert!(first.rendered);
        let fresh_checksum = platform.pixels.iter().fold(0u64, |acc, &p| {
            acc.wrapping_mul(31).wrapping_add(u64::from(p))
        });
        platform.now = Some(5099);
        assert!(!kernel.run_once(&mut platform).unwrap().rendered);
        platform.now = Some(5100);
        let expired = kernel.run_once(&mut platform).unwrap();
        assert!(expired.rendered && expired.presented);
        assert_eq!(expired.next_telemetry_deadline_ms, None);
        let stale_checksum = platform.pixels.iter().fold(0u64, |acc, &p| {
            acc.wrapping_mul(31).wrapping_add(u64::from(p))
        });
        assert_ne!(fresh_checksum, stale_checksum);
        assert!(!kernel.run_once(&mut platform).unwrap().rendered);
        platform.now = Some(5200);
        platform.sample = Some(Sample {
            data: sample,
            captured_at_ms: axia_telemetry::CaptureTimes::uniform(Some(5200)),
        });
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        let restored = platform.pixels.iter().fold(0u64, |acc, &p| {
            acc.wrapping_mul(31).wrapping_add(u64::from(p))
        });
        assert_eq!(fresh_checksum, restored);
    }
    #[test]
    fn source_handoff_never_revalidates_an_older_speed() {
        use axia_telemetry::{
            aggregate::{Timed, Update},
            sources::{SourceTimeouts, Sources},
        };
        let mut sources = Sources::<2>::new(SourceTimeouts::uniform([100, 1_000]));
        let mut platform = wait_platform();
        let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 0, 480, 272), 1_000);
        let timed = |value, captured_at_ms| Timed {
            value: Reading::valid(value),
            captured_at_ms,
        };
        let update = |value, time| Update {
            speed: Some(timed(value, time)),
            ..Update::default()
        };
        sources.observe(1, update(30, 1), Some(1)).unwrap();
        sources.observe(0, update(40, 10), Some(10)).unwrap();
        platform.inner.now = Some(10);
        let selected = sources.evaluate(Some(10));
        let deadline = selected.next_deadline_ms;
        assert_eq!(deadline, Some(110));
        platform.inner.sample = Some(selected.sample);
        let initial = kernel
            .drive_once_until(&mut platform, deadline)
            .unwrap()
            .iteration;
        assert_eq!(initial.next_telemetry_deadline_ms, Some(1_010));
        assert_eq!(platform.deadline, Some(110));
        let initial_pixels = platform.inner.pixels;

        // The preferred source expires at 110. The backup is still within its
        // own age limit, but is older than the value already published.
        platform.inner.now = Some(110);
        let unavailable = sources.evaluate(Some(110));
        assert_eq!(
            unavailable.sample.data.speed.quality,
            axia_telemetry::Quality::Unavailable
        );
        platform.inner.sample = Some(unavailable.sample);
        let expired = kernel.run_once(&mut platform).unwrap();
        assert!(expired.rendered && expired.presented);
        assert_eq!(expired.next_telemetry_deadline_ms, None);
        assert_ne!(platform.inner.pixels, initial_pixels);

        sources.observe(1, update(31, 111), Some(111)).unwrap();
        platform.inner.now = Some(111);
        platform.inner.sample = Some(sources.evaluate(Some(111)).sample);
        let recovered = kernel.run_once(&mut platform).unwrap();
        assert!(recovered.rendered && recovered.presented);
        assert_eq!(recovered.next_telemetry_deadline_ms, Some(1_111));
    }

    #[test]
    fn conflicting_speed_capture_is_hidden_and_marks_trip_incomplete() {
        use axia_telemetry::{
            aggregate::{Timed, Update},
            sources::{SourceTimeouts, Sources},
            trip::{Trip, TripError},
            validation::{Bounds, Limits},
            Quality,
        };
        let mut sources = Sources::<2>::new(SourceTimeouts::uniform([1000, 1000]));
        let limits = Limits {
            speed: Bounds::new(0, 200),
            ..Limits::default()
        };
        let update = |value, at| {
            limits.apply(Update {
                speed: Some(Timed {
                    value: Reading::valid(value),
                    captured_at_ms: at,
                }),
                ..Update::default()
            })
        };
        let mut platform = wait_platform();
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        let mut trip = Trip::new(1000);
        sources.observe(0, update(60, 10), Some(10)).unwrap();
        let selected = sources.evaluate(Some(10));
        trip.observe(10, selected.sample.data.speed).unwrap();
        platform.inner.now = Some(10);
        platform.inner.sample = Some(selected.sample);
        kernel.run_once(&mut platform).unwrap();
        let normal = platform.inner.pixels;

        assert_eq!(
            sources
                .observe(0, update(500, 10), Some(10))
                .unwrap()
                .rejected,
            1
        );
        let conflict = sources.evaluate(Some(10));
        assert_eq!(conflict.sample.data.speed.quality, Quality::Unavailable);
        assert_eq!(
            trip.observe(10, conflict.sample.data.speed),
            Err(TripError::ConflictingSample)
        );
        platform.inner.sample = Some(conflict.sample);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_ne!(platform.inner.pixels, normal);
        sources.observe(0, update(60, 10), Some(10)).unwrap();
        assert_eq!(
            sources.evaluate(Some(10)).sample.data.speed.quality,
            Quality::Unavailable
        );
        sources.observe(1, update(61, 11), Some(11)).unwrap();
        let recovered = sources.evaluate(Some(11));
        assert_eq!(recovered.sources.speed, Some(1));
        trip.observe(11, recovered.sample.data.speed).unwrap();
        assert_eq!(trip.metrics().distance_tenths.quality, Quality::Stale);
    }

    #[test]
    fn platform_delivers_independent_sensor_deadlines() {
        use axia_telemetry::{CaptureTimes, Sample, Status};
        let data = Telemetry {
            speed: Reading::valid(42),
            engine_temp: Reading::valid(90),
            status: Status::Normal,
            ..Telemetry::default()
        };
        let captured_at_ms = CaptureTimes {
            speed: Some(100),
            engine_temp: Some(1000),
            status: Some(1000),
            ..CaptureTimes::default()
        };
        let mut platform = TestPlatform {
            pixels: [0; 480 * 272 * 2],
            remaining: 0,
            presentations: 0,
            fail: false,
            sample: Some(Sample {
                data,
                captured_at_ms,
            }),
            now: Some(1000),
        };
        let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 0, 480, 272), 5000);
        let first = kernel.run_once(&mut platform).unwrap();
        assert_eq!(first.next_telemetry_deadline_ms, Some(5100));
        platform.now = Some(5100);
        let partial = kernel.run_once(&mut platform).unwrap();
        assert!(partial.rendered && partial.presented);
        assert_eq!(partial.next_telemetry_deadline_ms, Some(6000));
        platform.now = Some(6000);
        let final_expiry = kernel.run_once(&mut platform).unwrap();
        assert!(final_expiry.rendered && final_expiry.presented);
        assert_eq!(final_expiry.next_telemetry_deadline_ms, None);
    }
    #[test]
    fn aggregated_clock_failure_survives_until_the_kernel_receives_it() {
        use axia_telemetry::aggregate::{Aggregator, Timed, Update};
        let speed = |at| Update {
            speed: Some(Timed {
                value: Reading::valid(42),
                captured_at_ms: at,
            }),
            ..Update::default()
        };
        let mut aggregate = Aggregator::new();
        aggregate.merge(speed(1), Some(1));
        let mut platform = TestPlatform {
            pixels: [0; 480 * 272 * 2],
            remaining: 0,
            presentations: 0,
            fail: false,
            sample: Some(aggregate.snapshot()),
            now: Some(1),
        };
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        kernel.run_once(&mut platform).unwrap();
        let normal = platform.pixels;
        aggregate.merge(Update::default(), None);
        aggregate.merge(speed(2), Some(2));
        let failed = aggregate.evaluate();
        assert!(failed.clock_error);
        platform.sample = Some(failed.sample);
        platform.now = Some(2);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_ne!(platform.pixels, normal);
        aggregate.merge(speed(3), Some(3));
        platform.sample = Some(aggregate.snapshot());
        platform.now = Some(3);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_eq!(platform.pixels, normal);
    }
    #[test]
    fn aggregated_source_updates_keep_independent_kernel_deadlines() {
        use axia_telemetry::aggregate::{Aggregator, Timed, Update};
        let mut sources = Aggregator::new();
        let mut platform = TestPlatform {
            pixels: [0; 480 * 272 * 2],
            remaining: 0,
            presentations: 0,
            fail: false,
            sample: None,
            now: Some(100),
        };
        let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 0, 480, 272), 1000);
        sources.merge(
            Update {
                speed: Some(Timed {
                    value: Reading::valid(42),
                    captured_at_ms: 100,
                }),
                ..Update::default()
            },
            platform.now,
        );
        platform.sample = Some(sources.snapshot());
        assert_eq!(
            kernel
                .run_once(&mut platform)
                .unwrap()
                .next_telemetry_deadline_ms,
            Some(1100)
        );
        platform.now = Some(800);
        sources.merge(
            Update {
                engine_temp: Some(Timed {
                    value: Reading::valid(90),
                    captured_at_ms: 800,
                }),
                ..Update::default()
            },
            platform.now,
        );
        platform.sample = Some(sources.snapshot());
        assert_eq!(
            kernel
                .run_once(&mut platform)
                .unwrap()
                .next_telemetry_deadline_ms,
            Some(1100)
        );
        platform.now = Some(1100);
        let expired = kernel.run_once(&mut platform).unwrap();
        assert!(expired.rendered && expired.presented);
        assert_eq!(expired.next_telemetry_deadline_ms, Some(1800));
    }
    #[test]
    fn regressing_clock_cannot_restore_stale_display_until_high_water() {
        use axia_telemetry::Sample;
        let data = Telemetry {
            speed: Reading::valid(42),
            ..Telemetry::default()
        };
        let mut platform = TestPlatform {
            pixels: [0; 480 * 272 * 2],
            remaining: 0,
            presentations: 0,
            fail: false,
            sample: Some(Sample::uniform(data, Some(800))),
            now: Some(1000),
        };
        let mut kernel = Kernel::with_telemetry_timeout(Rect::new(0, 0, 480, 272), 5_000);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        let checksum = |pixels: &[u8]| {
            pixels.iter().fold(0u64, |acc, &p| {
                acc.wrapping_mul(31).wrapping_add(u64::from(p))
            })
        };
        let fresh = checksum(&platform.pixels);
        platform.now = Some(900);
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        let stale = checksum(&platform.pixels);
        assert_ne!(fresh, stale);
        platform.now = Some(950);
        platform.sample = Some(Sample::uniform(data, Some(950)));
        let partial = kernel.run_once(&mut platform).unwrap();
        assert_eq!(partial.next_telemetry_deadline_ms, None);
        assert_eq!(checksum(&platform.pixels), stale);
        platform.now = Some(1000);
        platform.sample = Some(Sample::uniform(data, Some(1000)));
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_eq!(checksum(&platform.pixels), fresh);
    }
    #[test]
    fn impossible_calendar_is_hidden_and_recovers_on_new_sample() {
        use axia_telemetry::{Quality, Sample};
        let mut data = Telemetry {
            year: 2024,
            month: 2,
            day: 29,
            hour: 12,
            minute: 30,
            clock_quality: Quality::Valid,
            ..Telemetry::default()
        };
        let mut platform = TestPlatform {
            pixels: [0; 480 * 272 * 2],
            remaining: 0,
            presentations: 0,
            fail: false,
            sample: Some(Sample::uniform(data, Some(100))),
            now: Some(100),
        };
        let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        let checksum = |pixels: &[u8]| {
            pixels.iter().fold(0u64, |acc, &p| {
                acc.wrapping_mul(31).wrapping_add(u64::from(p))
            })
        };
        let valid = checksum(&platform.pixels);
        data.year = 2023;
        platform.now = Some(101);
        platform.sample = Some(Sample::uniform(data, Some(101)));
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_ne!(checksum(&platform.pixels), valid);
        data.year = 2024;
        platform.now = Some(102);
        platform.sample = Some(Sample::uniform(data, Some(102)));
        assert!(kernel.run_once(&mut platform).unwrap().rendered);
        assert_eq!(checksum(&platform.pixels), valid);
    }
}
