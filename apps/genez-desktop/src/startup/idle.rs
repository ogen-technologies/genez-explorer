use eframe::egui;
use genez_application::profiles::ProfileCatalog;
use std::time::{Duration, Instant};

/// Unlocking leaves a key in the worker even if the user remains in the
/// launcher. All open keys share one lock action, so the shortest delay wins.
pub(super) fn delay(catalog: Option<&ProfileCatalog>) -> Option<Duration> {
    catalog?
        .profiles
        .iter()
        .filter(|p| !p.locked && p.protection.requires_unlock() && p.lock_minutes > 0)
        .map(|p| Duration::from_secs(u64::from(p.lock_minutes) * 60))
        .min()
}

struct Activity {
    instant: Instant,
    boot: Option<Duration>,
}
impl Activity {
    fn now() -> Self {
        #[cfg(target_os = "linux")]
        let boot = nix::time::ClockId::CLOCK_BOOTTIME
            .now()
            .ok()
            .map(Duration::from);
        #[cfg(not(target_os = "linux"))]
        let boot = None;
        Self {
            instant: Instant::now(),
            boot,
        }
    }
    fn since(&self, last: &Self) -> Duration {
        // Linux BOOTTIME includes suspend. Wall-clock edits cannot extend
        // the deadline and a missing clock falls back to monotonic time.
        self.boot.zip(last.boot).map_or_else(
            || self.instant.saturating_duration_since(last.instant),
            |(now, then)| now.saturating_sub(then),
        )
    }
}

#[derive(Default)]
pub(super) struct IdleTimer(Option<Activity>);
impl IdleTimer {
    pub fn arm_draft(&mut self, ctx: &egui::Context, pending: bool) {
        if !pending {
            self.0 = None;
        } else if self.0.is_none() {
            self.0 = Some(Activity::now());
            ctx.request_repaint_after(DRAFT_LIMIT);
        }
    }

    pub fn draft_expired(&mut self, ctx: &egui::Context) -> bool {
        self.0.is_some() && self.expired(ctx, Some(DRAFT_LIMIT))
    }

    pub fn expired(&mut self, ctx: &egui::Context, limit: Option<Duration>) -> bool {
        let Some(limit) = limit else {
            self.0 = None;
            return false;
        };
        let activity = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { .. }
                        | egui::Event::MouseWheel { .. }
                        | egui::Event::Key { .. }
                        | egui::Event::Text(_)
                        | egui::Event::Paste(_)
                        | egui::Event::Touch { .. }
                )
            })
        });
        let remaining = self.remaining(Activity::now(), limit, activity);
        if remaining.is_zero() {
            return true;
        }
        ctx.request_repaint_after(remaining);
        false
    }

    fn remaining(&mut self, now: Activity, limit: Duration, input: bool) -> Duration {
        let elapsed = self
            .0
            .as_ref()
            .map_or(Duration::ZERO, |last| now.since(last));
        // A key press after wake-up must not renew an expired session.
        if elapsed >= limit {
            return Duration::ZERO;
        }
        if self.0.is_none() || input {
            self.0 = Some(now);
            limit
        } else {
            limit - elapsed
        }
    }
}

const DRAFT_LIMIT: Duration =
    Duration::from_secs(genez_application::profiles::DEFAULT_LOCK_MINUTES as u64 * 60);

#[cfg(test)]
mod tests {
    use super::*;
    use genez_application::profiles::{BrowserProfile, ProfileId, ProfileProtection};

    #[test]
    fn pending_input_expires_without_any_open_profile_and_submission_disarms_it() {
        let ctx = egui::Context::default();
        let mut timer = IdleTimer::default();
        assert!(!timer.draft_expired(&ctx));
        timer.arm_draft(&ctx, true);
        assert!(!timer.draft_expired(&ctx));
        let activity = timer.0.as_mut().unwrap();
        activity.boot = None;
        activity.instant -= DRAFT_LIMIT;
        timer.arm_draft(&ctx, true);
        assert!(timer.draft_expired(&ctx));
        timer.arm_draft(&ctx, false);
        assert!(!timer.draft_expired(&ctx));
    }

    #[test]
    fn launcher_and_browser_lock_every_open_protected_key_at_the_shortest_delay() {
        let new = |id| {
            BrowserProfile::new(ProfileId::parse(&format!("{id:032x}")).unwrap(), "Test").unwrap()
        };
        let mut catalog = ProfileCatalog::new(new(0)).unwrap();
        assert_eq!(delay(Some(&catalog)), None);
        catalog.profiles[0].protection = ProfileProtection::Pattern;
        assert_eq!(delay(Some(&catalog)), Some(Duration::from_secs(300)));
        let mut second = new(1);
        second.protection = ProfileProtection::Passphrase;
        second.lock_minutes = 1;
        catalog.profiles.push(second);
        assert_eq!(delay(Some(&catalog)), Some(Duration::from_secs(60)));
        catalog.profiles[1].locked = true;
        catalog.profiles[0].lock_minutes = 0;
        assert_eq!(delay(Some(&catalog)), None);
    }

    #[test]
    fn suspend_counts_as_inactivity_and_late_input_does_not_unlock() {
        let instant = Instant::now();
        let at = |s| Activity {
            instant,
            boot: Some(Duration::from_secs(s)),
        };
        let mut timer = IdleTimer::default();
        let limit = Duration::from_secs(300);
        assert_eq!(timer.remaining(at(0), limit, false), limit);
        assert_eq!(
            timer.remaining(at(298), limit, false),
            Duration::from_secs(2)
        );
        assert_eq!(timer.remaining(at(299), limit, true), limit);
        assert_eq!(timer.remaining(at(599), limit, true), Duration::ZERO);
    }
}
