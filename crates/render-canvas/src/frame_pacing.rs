//! Per-output pacing for the modal overlay. DXGI latency signals are consumable.
//! A wake from MsgWaitForMultipleObjectsEx counts as the wait for that frame.

use crate::RenderError;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, INFINITE, SetWaitableTimer,
    TIMER_ALL_ACCESS, WaitForSingleObjectEx,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, QS_ALLINPUT,
};

// Matches DirtyMonitorTracker's u32. One additional slot is reserved for the clock.
pub(crate) const MAX_OUTPUTS: usize = u32::BITS as usize;

pub(crate) struct FrameClock {
    period: Duration,
    earliest: Instant,
    waiting_since: Option<Instant>,
    busy_since: Option<Instant>,
    acquired: bool,
    pub(crate) wait_failed: bool,
    pub(crate) presented: bool,
}

impl FrameClock {
    pub(crate) fn new(refresh_hz: u32) -> Self {
        // GDI uses 0 and 1 for the default display frequency.
        let hz = if refresh_hz <= 1 { 60 } else { refresh_hz };
        Self {
            period: Duration::from_secs_f64(1.0 / hz.clamp(10, 1000) as f64),
            earliest: Instant::now(),
            waiting_since: None,
            busy_since: None,
            acquired: false,
            wait_failed: false,
            presented: false,
        }
    }

    pub(crate) fn signal(&mut self) {
        self.waiting_since = None;
        self.acquired = true;
    }

    fn watchdog(&self, since: Instant) -> Instant {
        since + (self.period * 4).max(Duration::from_millis(100))
    }

    /// Check only a dirty output. An immediately signalled chain can still accept
    /// hundreds of discarded frames per second, so enforce its refresh budget too.
    pub(crate) fn acquire(&mut self, now: Instant, handle: Option<HANDLE>) -> bool {
        if now < self.earliest {
            return false;
        }
        if let Some(h) = handle.filter(|_| !self.acquired && !self.wait_failed) {
            match unsafe { WaitForSingleObjectEx(h, 0, false) } {
                WAIT_OBJECT_0 => self.signal(),
                WAIT_TIMEOUT => {
                    let since = *self.waiting_since.get_or_insert(now);
                    if now < self.watchdog(since) {
                        return false;
                    }
                    // A broken driver must not strand the last mouse update forever.
                    self.wait_failed = true;
                }
                _ => self.wait_failed = true,
            }
        }
        self.waiting_since = None;
        true
    }

    pub(crate) fn submitted(
        &mut self,
        started: Instant,
        end: Instant,
        accepted: bool,
    ) -> Result<(), RenderError> {
        if !accepted {
            // Bound repeated failures even if the first frame never becomes visible.
            let since = *self.busy_since.get_or_insert(end);
            if end.duration_since(since) >= Duration::from_secs(2) {
                return Err(RenderError::DComp(
                    "DXGI Present busy for 2 s (DXGI_ERROR_WAS_STILL_DRAWING)".into(),
                ));
            }
            // WAS_STILL_DRAWING did not queue anything. Keep the signal already
            // consumed and back off so a busy GPU cannot cause a polling loop.
            self.earliest =
                end + (self.period / 2).clamp(Duration::from_millis(2), Duration::from_millis(8));
            return Ok(());
        }
        self.busy_since = None;
        self.acquired = false;
        self.presented = true;
        // Absorb small timer jitter without accumulating drift or catching up
        // with a burst of frames after idle time or a long draw.
        let late = started.saturating_duration_since(self.earliest);
        self.earliest = if late < self.period / 4 {
            self.earliest + self.period
        } else {
            started + self.period
        };
        Ok(())
    }
}

/// One auto-reset, one-shot timer per session. Older Windows builds can use the
/// message wait timeout. No process-wide timer resolution change or idle polling.
pub(crate) struct FrameWait {
    timer: Option<HANDLE>,
    armed: Option<Instant>,
}

impl FrameWait {
    pub(crate) fn new() -> Self {
        let timer = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .ok();
        Self { timer, armed: None }
    }

    fn arm(&mut self, deadline: Instant, delay: Duration) -> Option<HANDLE> {
        let timer = self.timer?;
        if self.armed != Some(deadline) {
            let relative = -(delay.as_nanos().div_ceil(100) as i64).max(1);
            unsafe { SetWaitableTimer(timer, &relative, 0, None, None, false) }.ok()?;
            self.armed = Some(deadline);
        }
        Some(timer)
    }

    /// Wait on just the dirty monitors. An empty list sleeps until new input.
    /// Return the monitor whose DXGI readiness signal we consumed, if any.
    pub(crate) fn wait<'a>(
        &mut self,
        dirty: impl Iterator<Item = (usize, &'a FrameClock, Option<HANDLE>)>,
    ) -> Result<Option<usize>, RenderError> {
        let mut handles = [HANDLE::default(); MAX_OUTPUTS + 1];
        let mut indices = [0; MAX_OUTPUTS];
        let mut count = 0;
        let mut deadline = None::<Instant>;
        for (idx, clock, handle) in dirty {
            let due = if let (Some(since), Some(h)) = (clock.waiting_since, handle) {
                handles[count] = h;
                indices[count] = idx;
                count += 1;
                clock.watchdog(since)
            } else {
                clock.earliest
            };
            deadline = Some(deadline.map_or(due, |d| d.min(due)));
        }
        let mut len = count;
        let mut timeout = INFINITE;
        if let Some(due) = deadline {
            let delay = due.saturating_duration_since(Instant::now());
            if delay.is_zero() {
                return Ok(None);
            }
            if let Some(timer) = self.arm(due, delay) {
                handles[len] = timer;
                len += 1;
            } else {
                timeout = delay.as_nanos().div_ceil(1_000_000) as u32;
            }
        }
        let result = unsafe {
            MsgWaitForMultipleObjectsEx(
                Some(&handles[..len]),
                timeout,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        if result == WAIT_FAILED {
            return Err(RenderError::Window(format!(
                "Frame wait failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        let index = result.0 as usize;
        if index < count {
            return Ok(Some(indices[index]));
        }
        if index == count && len > count {
            self.armed = None;
        }
        Ok(None)
    }
}

impl Drop for FrameWait {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            let _ = unsafe { CloseHandle(timer) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Threading::{CreateEventW, SetEvent};

    #[test]
    fn refresh_budgets_are_independent_and_idle_time_never_builds_credit() {
        for (hz, expected) in [(0, 60), (1, 60), (60, 60), (144, 144), (240, 240)] {
            let mut clock = FrameClock::new(hz);
            let period = Duration::from_secs_f64(1.0 / expected as f64);
            let first = clock.earliest;
            assert!(clock.acquire(first, None));
            clock.submitted(first, first, true).unwrap();
            assert!(!clock.acquire(first + period / 2, None));
            assert!(clock.acquire(first + period, None));
            let after_idle = first + Duration::from_secs(10);
            clock.submitted(after_idle, after_idle, true).unwrap();
            assert!(!clock.acquire(after_idle, None));
            assert_eq!(clock.earliest, after_idle + period);
        }
    }

    #[test]
    fn wake_consumes_one_signal_and_busy_retry_keeps_it() {
        let event = unsafe { CreateEventW(None, false, false, None) }.unwrap();
        let mut clock = FrameClock::new(60);
        let first = clock.earliest;
        assert!(!clock.acquire(first, Some(event)));
        unsafe { SetEvent(event) }.unwrap();
        let mut wait = FrameWait::new();
        let ready = wait
            .wait(std::iter::once((3, &clock, Some(event))))
            .unwrap();
        assert_eq!(ready, Some(3));
        assert_eq!(
            unsafe { WaitForSingleObjectEx(event, 0, false) },
            WAIT_TIMEOUT
        );
        clock.signal();
        assert!(clock.acquire(first, Some(event)));
        clock.submitted(first, first, false).unwrap();
        assert!(!clock.presented);
        assert!(!clock.acquire(first, Some(event)));
        let retry = clock.earliest;
        assert!(clock.acquire(retry, Some(event)));
        clock.submitted(retry, retry, true).unwrap();
        assert!(clock.presented);
        assert!(!clock.acquire(clock.earliest, Some(event)));
        unsafe { CloseHandle(event) }.unwrap();
    }

    #[test]
    fn missing_signal_switches_to_timed_pacing() {
        let event = unsafe { CreateEventW(None, false, false, None) }.unwrap();
        let mut clock = FrameClock::new(60);
        let start = clock.earliest;
        assert!(!clock.acquire(start, Some(event)));
        assert!(!clock.acquire(start + Duration::from_millis(99), Some(event)));
        let fallback = start + Duration::from_millis(100);
        assert!(clock.acquire(fallback, Some(event)));
        assert!(clock.wait_failed);
        clock.submitted(fallback, fallback, true).unwrap();
        assert!(!clock.acquire(fallback, Some(event)));
        assert!(clock.acquire(clock.earliest, Some(event)));
        unsafe { CloseHandle(event) }.unwrap();
    }

    #[test]
    fn consecutive_busy_retries_are_bounded_and_success_resets_the_timeout() {
        let mut clock = FrameClock::new(60);
        let t = clock.earliest;
        let second = Duration::from_secs(1);
        clock.submitted(t, t, false).unwrap();
        clock.submitted(t + second, t + second, true).unwrap();
        let next = t + 3 * second;
        clock.submitted(next, next, false).unwrap();
        let timeout = next + 2 * second;
        assert!(clock.submitted(timeout, timeout, false).is_err());
    }
}
