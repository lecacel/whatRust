//! Important-chat reminders (Gregory fork). Stored locally in
//! `reminders.json` next to settings.json (atomic writes via jsonfile, with
//! the usual .bak/.corrupt handling). A reminder only notifies Gregory
//! himself; it never sends anything to the chat. It is deliberately not
//! part of the settings backup: it carries chat names and times.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reminder {
    pub id: String,
    pub account_id: String,
    pub chat_title: String,
    pub note: String,
    /// Unix seconds when it should fire.
    pub due_unix: i64,
    pub created_unix: i64,
    /// Set when it has fired (claimed before the toast is shown, so a crash
    /// or restart can never fire it twice).
    pub fired_unix: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemindersFile {
    pub reminders: Vec<Reminder>,
    pub next_seq: u32,
}

impl Default for RemindersFile {
    fn default() -> Self {
        Self {
            reminders: Vec::new(),
            next_seq: 1,
        }
    }
}

/// Held across each load-modify-save so the scheduler and the UI commands
/// cannot interleave and lose a change.
static MUTATIONS: Mutex<()> = Mutex::new(());

pub fn lock_mutations() -> std::sync::MutexGuard<'static, ()> {
    MUTATIONS.lock().unwrap_or_else(|e| e.into_inner())
}

pub const MAX_ACTIVE: usize = 200;
/// A reminder further than a year out is a typo, not a plan.
pub const MAX_AHEAD_SECS: i64 = 366 * 24 * 3600;

fn reminders_path(app: &AppHandle) -> tauri::Result<PathBuf> {
    let dir = app.path().app_config_dir()?;
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join("reminders.json"))
}

pub fn load(app: &AppHandle) -> RemindersFile {
    use crate::jsonfile::Loaded;
    let Ok(path) = reminders_path(app) else {
        return RemindersFile::default();
    };
    match crate::jsonfile::read::<RemindersFile>(&path) {
        Loaded::Ok(f) | Loaded::Recovered(f) => f,
        Loaded::Missing => RemindersFile::default(),
        Loaded::Corrupt => {
            crate::jsonfile::preserve_corrupt(&path);
            RemindersFile::default()
        }
    }
}

pub fn save(app: &AppHandle, f: &RemindersFile) -> tauri::Result<()> {
    let path = reminders_path(app)?;
    crate::jsonfile::save(&path, f)?;
    Ok(())
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Validate and append a reminder. Pure (no I/O) so it is unit-tested.
pub fn add(
    f: &mut RemindersFile,
    account_id: &str,
    chat_title: &str,
    note: &str,
    due_unix: i64,
    now: i64,
) -> Result<Reminder, String> {
    let chat_title: String = chat_title.trim().chars().take(256).collect();
    let note: String = note.trim().chars().take(500).collect();
    if chat_title.is_empty() {
        return Err(crate::i18n::tr("Informe o nome da conversa.").into_owned());
    }
    if due_unix <= now {
        return Err(crate::i18n::tr("O horário do lembrete já passou.").into_owned());
    }
    if due_unix - now > MAX_AHEAD_SECS {
        return Err(crate::i18n::tr("O horário do lembrete está muito longe.").into_owned());
    }
    if f.reminders
        .iter()
        .filter(|r| r.fired_unix.is_none())
        .count()
        >= MAX_ACTIVE
    {
        return Err(crate::i18n::tr("Há lembretes demais ativos.").into_owned());
    }
    let reminder = Reminder {
        id: format!("rem-{}", f.next_seq),
        account_id: account_id.to_string(),
        chat_title,
        note,
        due_unix,
        created_unix: now,
        fired_unix: None,
    };
    f.next_seq += 1;
    f.reminders.push(reminder.clone());
    Ok(reminder)
}

pub fn remove(f: &mut RemindersFile, id: &str) -> bool {
    let before = f.reminders.len();
    f.reminders.retain(|r| r.id != id);
    f.reminders.len() != before
}

/// Move a reminder to a new time and re-arm it (snooze).
pub fn snooze(f: &mut RemindersFile, id: &str, due_unix: i64, now: i64) -> Result<(), String> {
    if due_unix <= now || due_unix - now > MAX_AHEAD_SECS {
        return Err(crate::i18n::tr("O horário do lembrete já passou.").into_owned());
    }
    let Some(r) = f.reminders.iter_mut().find(|r| r.id == id) else {
        return Err(crate::i18n::tr("Lembrete não encontrado.").into_owned());
    };
    r.due_unix = due_unix;
    r.fired_unix = None;
    Ok(())
}

/// Claim every reminder due at `now`: mark fired first (the caller saves
/// before showing any toast), return the claimed ones.
pub fn claim_due(f: &mut RemindersFile, now: i64) -> Vec<Reminder> {
    let mut due = Vec::new();
    for r in &mut f.reminders {
        if r.fired_unix.is_none() && r.due_unix <= now {
            r.fired_unix = Some(now);
            due.push(r.clone());
        }
    }
    due
}

/// Drop fired reminders older than a week so the file stays small; the
/// Settings list shows recent fired ones as proof they rang.
pub fn prune(f: &mut RemindersFile, now: i64) {
    f.reminders
        .retain(|r| r.fired_unix.is_none_or(|t| now - t < 7 * 24 * 3600));
}

/// Background scheduler: every 20 seconds, fire due reminders. While the
/// app is locked nothing is claimed, so chat names/notes never appear on a
/// locked screen; the next poll after unlock fires them. Reminders that
/// came due while the app was closed fire once at the next start; a large
/// backlog collapses into one summary toast.
pub fn spawn_scheduler(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(20));
        if !crate::lock::is_unlocked(&app) {
            continue;
        }
        let due = {
            let _guard = lock_mutations();
            let mut f = load(&app);
            let due = claim_due(&mut f, now_unix());
            if !due.is_empty() {
                prune(&mut f, now_unix());
                if save(&app, &f).is_err() {
                    continue;
                }
            }
            due
        };
        if due.len() > 3 {
            crate::notify::show(
                &app,
                crate::i18n::tr("Lembretes").as_ref(),
                &crate::i18n::trf("{0} lembretes venceram.", &[&due.len()]),
            );
            continue;
        }
        for r in due {
            let label = crate::accounts::window_label(&r.account_id);
            let title = crate::i18n::trf("Lembrete — {0}", &[&r.chat_title]);
            let body = if r.note.is_empty() {
                crate::i18n::tr("Conversa marcada como importante.").into_owned()
            } else {
                r.note.clone()
            };
            crate::notify::show_for_account(&app, &label, &title, &body);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_validates_and_caps() {
        let mut f = RemindersFile::default();
        assert!(add(&mut f, "default", "  ", "", 2000, 1000).is_err());
        assert!(
            add(&mut f, "default", "Mark", "", 1000, 1000).is_err(),
            "past"
        );
        assert!(add(
            &mut f,
            "default",
            "Mark",
            "",
            1000 + MAX_AHEAD_SECS + 1,
            1000
        )
        .is_err());
        let r = add(&mut f, "default", " Mark ", " kirim file ", 2000, 1000).unwrap();
        assert_eq!(r.id, "rem-1");
        assert_eq!(r.chat_title, "Mark");
        assert_eq!(r.note, "kirim file");
    }

    #[test]
    fn claim_due_fires_once() {
        let mut f = RemindersFile::default();
        add(&mut f, "default", "A", "", 1500, 1000).unwrap();
        add(&mut f, "default", "B", "", 3000, 1000).unwrap();
        assert_eq!(claim_due(&mut f, 2000).len(), 1);
        assert!(claim_due(&mut f, 2000).is_empty(), "never twice");
        snooze(&mut f, "rem-1", 2500, 2000).unwrap();
        assert_eq!(claim_due(&mut f, 2600).len(), 1, "snooze re-arms");
    }

    #[test]
    fn remove_and_prune() {
        let mut f = RemindersFile::default();
        add(&mut f, "default", "A", "", 1500, 1000).unwrap();
        claim_due(&mut f, 1500);
        prune(&mut f, 1500 + 8 * 24 * 3600);
        assert!(f.reminders.is_empty());
        add(&mut f, "default", "B", "", 2000, 1000).unwrap();
        assert!(remove(&mut f, "rem-2"));
        assert!(!remove(&mut f, "rem-2"));
    }
}
