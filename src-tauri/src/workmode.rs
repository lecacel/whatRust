//! Work mode (Gregory fork): one toggle that overlays the existing
//! foundations — only work accounts notify, the privacy blur is forced on,
//! and hiding to the tray locks the app. It never rewrites the user's own
//! settings: every effect is `permanent OR overlay`, so switching work mode
//! off restores exactly what was there before.
//!
//! The effective state is the manual switch OR the schedule (weekdays +
//! HH:MM window, which may cross midnight for night retail work).

use crate::settings::{in_quiet_window, parse_hhmm, Settings};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Manager};

/// Last effective state the watcher applied, so transitions (schedule
/// starting/ending) re-apply effects exactly once.
static APPLIED: AtomicBool = AtomicBool::new(false);

/// Is the schedule active at `weekday` (1 = Monday .. 7 = Sunday) and
/// `now` minutes after midnight? A window crossing midnight belongs to the
/// day it started: at 01:00 inside 19:00-02:00, yesterday's weekday decides.
pub fn schedule_active(s: &Settings, weekday: u32, now: u32) -> bool {
    if !s.work_schedule_enabled {
        return false;
    }
    let (Some(start), Some(end)) = (parse_hhmm(&s.work_start), parse_hhmm(&s.work_end)) else {
        return false;
    };
    if !in_quiet_window(start, end, now) {
        return false;
    }
    let day = if start > end && now < end {
        // After midnight: the window started yesterday.
        if weekday == 1 {
            7
        } else {
            weekday - 1
        }
    } else {
        weekday
    };
    s.work_days.contains(&day)
}

/// Effective work mode for these settings at this moment.
pub fn effective_at(s: &Settings, weekday: u32, now: u32) -> bool {
    s.work_mode_manual || schedule_active(s, weekday, now)
}

/// Effective work mode right now (local time).
pub fn effective(s: &Settings) -> bool {
    use chrono::{Datelike, Timelike};
    let now = chrono::Local::now();
    let weekday = now.weekday().num_days_from_monday() + 1;
    effective_at(s, weekday, now.hour() * 60 + now.minute())
}

/// Whether this account label may notify under work mode. Unknown accounts
/// count as non-work (they are not marked), except that with no account
/// marked as work at all nothing is silenced — silencing everything because
/// the user forgot to mark an account would swallow work messages.
pub fn may_notify(s: &Settings, accounts: &crate::accounts::AccountsFile, label: &str) -> bool {
    if !effective(s) || !s.work_notify_only {
        return true;
    }
    if !accounts.accounts.iter().any(|a| a.work) {
        return true;
    }
    crate::accounts::is_work_label(accounts, label)
}

/// Whether the work-mode privacy blur applies to this account window.
/// Only accounts marked as work blur; personal accounts stay clear even
/// while work mode is on.
pub fn blur_for_label(s: &Settings, accounts: &crate::accounts::AccountsFile, label: &str) -> bool {
    effective(s) && s.work_blur && crate::accounts::is_work_label(accounts, label)
}

/// Push the current effective state into every account page (blur overlay),
/// the notification tones, the tray menu and the in-page state broadcast.
pub fn apply_effects(app: &AppHandle) {
    let s = crate::settings::load(app);
    let on = effective(&s);
    APPLIED.store(on, Ordering::SeqCst);
    let accounts = crate::accounts::load(app);
    for (label, view) in app.webviews() {
        if crate::accounts::id_from_label(&label).is_some() {
            let blur = blur_for_label(&s, &accounts, &label);
            let _ = view.eval(format!(
                "window.__whatrustPrivacy&&window.__whatrustPrivacy.setWorkBlur&&window.__whatrustPrivacy.setWorkBlur({blur})"
            ));
        }
    }
    crate::window::apply_notification_sound(app, &s);
    crate::tray::rebuild_menu(app);
    crate::integration::broadcast(app);
    crate::dlog::log(&format!("work mode: effective={on}"));
}

/// Flip the manual switch, persist it, and apply the effects. Returns the
/// new effective state.
pub fn toggle(app: &AppHandle) -> bool {
    let mut s = crate::settings::load(app);
    s.work_mode_manual = !s.work_mode_manual;
    let _ = crate::settings::save(app, &s);
    apply_effects(app);
    effective(&s)
}

/// Set the manual switch explicitly (Settings UI / tray). Returns effective.
pub fn set_manual(app: &AppHandle, on: bool) -> bool {
    let mut s = crate::settings::load(app);
    if s.work_mode_manual != on {
        s.work_mode_manual = on;
        let _ = crate::settings::save(app, &s);
    }
    apply_effects(app);
    effective(&s)
}

/// Whether hiding to the tray should lock right now because of work mode
/// (on top of the app-lock's own lock-on-hide setting). Needs an active
/// app lock; without a password there is nothing to lock with.
pub fn lock_on_hide(app: &AppHandle) -> bool {
    let s = crate::settings::load(app);
    effective(&s) && s.work_lock_on_hide && crate::applock::load(app).is_active()
}

/// Background watcher: notice schedule transitions within half a minute and
/// re-apply effects. Started once from setup.
pub fn spawn_watcher(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(30));
        let s = crate::settings::load(&app);
        if effective(&s) != APPLIED.load(Ordering::SeqCst) {
            apply_effects(&app);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scheduled() -> Settings {
        Settings {
            work_schedule_enabled: true,
            work_start: "08:00".into(),
            work_end: "17:00".into(),
            work_days: vec![1, 2, 3, 4, 5],
            ..Settings::default()
        }
    }

    #[test]
    fn schedule_respects_days_and_hours() {
        let s = scheduled();
        assert!(schedule_active(&s, 1, 9 * 60));
        assert!(!schedule_active(&s, 1, 7 * 60));
        assert!(!schedule_active(&s, 6, 9 * 60), "Saturday is not listed");
        assert!(!schedule_active(&Settings::default(), 1, 9 * 60));
    }

    #[test]
    fn night_window_belongs_to_the_starting_day() {
        let mut s = scheduled();
        s.work_start = "19:00".into();
        s.work_end = "02:00".into();
        s.work_days = vec![5]; // Friday night into Saturday morning
        assert!(schedule_active(&s, 5, 23 * 60));
        assert!(
            schedule_active(&s, 6, 60),
            "01:00 Saturday is Friday's window"
        );
        assert!(!schedule_active(&s, 6, 23 * 60));
        assert!(
            !schedule_active(&s, 5, 60),
            "01:00 Friday is Thursday's window"
        );
    }

    #[test]
    fn manual_switch_wins_over_schedule() {
        let mut s = scheduled();
        s.work_mode_manual = true;
        assert!(effective_at(&s, 7, 3 * 60));
    }

    #[test]
    fn may_notify_only_silences_non_work_accounts() {
        let mut f = crate::accounts::AccountsFile::default();
        let other = crate::accounts::add(&mut f, "Pribadi");
        let mut s = Settings::default();
        s.work_mode_manual = true;
        // Nobody marked as work yet: nothing is silenced.
        assert!(may_notify(&s, &f, "wa-default"));
        crate::accounts::set_work(&mut f, "default", true).unwrap();
        assert!(may_notify(&s, &f, "wa-default"));
        assert!(!may_notify(
            &s,
            &f,
            &crate::accounts::window_label(&other.id)
        ));
        s.work_notify_only = false;
        assert!(may_notify(
            &s,
            &f,
            &crate::accounts::window_label(&other.id)
        ));
    }

    #[test]
    fn work_blur_only_applies_to_work_accounts() {
        let mut f = crate::accounts::AccountsFile::default();
        let other = crate::accounts::add(&mut f, "Pribadi");
        let mut s = Settings::default();
        s.work_mode_manual = true;
        assert!(s.work_blur);
        // Nobody marked as work yet: nothing blurs.
        assert!(!blur_for_label(&s, &f, "wa-default"));
        crate::accounts::set_work(&mut f, "default", true).unwrap();
        assert!(blur_for_label(&s, &f, "wa-default"));
        assert!(!blur_for_label(
            &s,
            &f,
            &crate::accounts::window_label(&other.id)
        ));
        s.work_mode_manual = false;
        assert!(!blur_for_label(&s, &f, "wa-default"));
    }
}
