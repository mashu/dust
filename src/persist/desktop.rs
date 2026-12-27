//! Files under one directory: the desktop and mobile store.

use std::cell::{Cell, RefCell};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use cw_core::{AutoLevelCounters, CountersKey, TrainingSettings};

use super::backup::{BackedUp, BackupFile, NotSaved};
use super::disk::{
    aside_name, flush, move_aside, save_streamed, shown, sync_dir, temporary, write_whole,
};
use super::files::HistoryFiles;
use super::progress::HistoryProgress;
use super::record::{
    Deletions, HistoryChange, HistoryLoad, HistoryNotice, Pending, Record, RecordId, Unopened, done,
};
use super::worker::{FLUSH_WITHIN, HistoryJobs, Loading};
use super::{
    BackupSaving, CutOff, CutOffTaking, HistorySaved, Lock, LockHeld, Locking, MarkId, OpenSession,
    SETTINGS_HELD, SessionKey, SetAside, Store, TakenMark, over_stored, read_settings_from,
    unmarked,
};

const THEME: &str = "theme.txt";
const TUTORIAL: &str = "tutorial_done.txt";
const TOLD_OF_PADDLE_KEYS: &str = "told_of_paddle_keys.txt";
const SETTINGS: &str = "settings.json";
const COUNTERS: &str = "auto_adjust.json";
const LAST_BACKUP: &str = "last_backup.txt";
const SENDING: &str = "sending.json";
/// What sync keeps ([`Store::load_sync`]).
const SYNC: &str = "sync.json";
/// The sessions and runs marked open ([`Store::mark_open`]): each copy of
/// the app's as `<id>.json`, beside `<id>.lock`, which that copy holds
/// locked for as long as its session runs. A copy that stops, however it
/// stops, lets go of its lock, so a mark nobody holds was cut off, and one
/// held belongs to a window still running it, or to one that took it as
/// cut off and holds it until its own mark holds what it carried.
const OPEN: &str = "open";

/// How large the history may grow before the backup card says Android's
/// own backup of the app is about to leave it out: 20 MB, short of the
/// 25 MB past which Android backs up nothing of an app at all.
const DEVICE_BACKUP_WARN_BYTES: u64 = 20_000_000;

/// Whether a history of `bytes`, on Android or not, is past what Android's
/// own backup of the app takes, or nearly: only Android's has such a
/// limit, and an iPhone's iCloud backup none an app need fear.
fn outgrows_device_backup(bytes: u64, android: bool) -> bool {
    android && bytes > DEVICE_BACKUP_WARN_BYTES
}

/// Files under one directory. The directory is a field rather than a global
/// so a test can point one at a scratch folder.
pub struct DesktopStore {
    root: PathBuf,
    /// Where sync keeps what it keeps: the store's folder, but on Android,
    /// the app's folder that Android's own backup leaves out, as it holds
    /// the key to the copy in the user's Drive.
    sync_dir: PathBuf,
    /// Where backup files go, when there is anywhere the user can reach.
    backup_folder: Option<PathBuf>,
    /// How the user moves a backup file out of the app, where it is saved
    /// inside it ([`Store::backups_inside_app`]).
    backups_inside: Option<&'static str>,
    /// The stored settings could not be read, nor moved out of the way, the
    /// last time they were read, so they are not to be written over until
    /// a read says otherwise.
    settings_held: Cell<bool>,
    /// What reads set aside, not yet told of ([`Store::take_set_aside`]).
    set_aside: RefCell<Vec<SetAside>>,
    /// This copy's mark, while its session is marked open.
    open_held: RefCell<Option<HeldMark>>,
    /// The marks of sessions cut off that this copy took, held locked and
    /// left where they are until it lets go of them
    /// ([`Store::release_cut_off`]).
    taken: RefCell<Vec<HeldMark>>,
    /// Of those, the ones whose sessions this copy's mark carries, to go
    /// once that mark is on the disk for good ([`Self::release_carried`]).
    releasing: RefCell<Vec<HeldMark>>,
    /// This copy's mark could not be written as it was last asked to be:
    /// what the marks it carries for held, it may hold none of.
    mark_failed: Cell<bool>,
    /// The runs asked for whose file could not be read just then, by what
    /// each counts: read as none, so what is counted on from one is not
    /// stored ([`Store::save_auto_counters`]).
    counters_unread: RefCell<Vec<String>>,
    /// The history by record, under `history/` ([`HistoryFiles`]), read and
    /// written on a thread of its own ([`HistoryJobs`]).
    history: HistoryJobs,
    /// The history as it is being read for the app to open on, started
    /// as the app started ([`preload`]): taken by the first load.
    loading: RefCell<Option<Loading>>,
}

/// The history read as the app starts ([`preload`]), for the store the app
/// opens on to take.
struct Preloaded {
    root: PathBuf,
    history: HistoryJobs,
    loading: Loading,
}

static PRELOADED: Mutex<Option<Preloaded>> = Mutex::new(None);

/// Start reading the history, on its own thread, as the app starts: before
/// its window is up, so the webview starts up meanwhile, and the app opens
/// on its boot screen only for what is left of it to read, if anything
/// ([`Store::history_progress`]).
pub(super) fn preload() {
    let root = data_dir();
    let history = HistoryJobs::on_worker(HistoryFiles::at(&root));
    let loading = history.start_load();
    *PRELOADED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Preloaded {
        root,
        history,
        loading,
    });
}

/// A copy's mark ([`OPEN`]), or one of a session cut off that it took: its
/// id, and the lock it holds on it.
struct HeldMark {
    id: String,
    lock: fs::File,
}

impl DesktopStore {
    /// The app's store, its history read and written on a thread of its
    /// own: the one started as the app started, where it is the same
    /// folder's ([`preload`]).
    pub fn new() -> Self {
        let root = data_dir();
        let preloaded = PRELOADED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .filter(|preloaded| preloaded.root == root);
        let (history, loading) = match preloaded {
            Some(Preloaded {
                history, loading, ..
            }) => (history, Some(loading)),
            None => (HistoryJobs::on_worker(HistoryFiles::at(&root)), None),
        };
        Self {
            backup_folder: backup_folder(),
            backups_inside: backups_inside_app(),
            loading: RefCell::new(loading),
            sync_dir: sync_dir_for(&root),
            ..Self::with_history(root, history)
        }
    }

    /// Files under `root`, and no backups, the history read and written
    /// then and there: for a test, which looks at once.
    #[cfg(test)]
    pub fn at(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let history = HistoryJobs::inline(HistoryFiles::at(&root));
        Self::with_history(root, history)
    }

    /// Files under `root`, and no backups, the history read and written on
    /// a thread of its own, as the app's are.
    #[cfg(test)]
    pub fn on_worker_at(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let history = HistoryJobs::on_worker(HistoryFiles::at(&root));
        Self::with_history(root, history)
    }

    fn with_history(root: PathBuf, history: HistoryJobs) -> Self {
        Self {
            history,
            loading: RefCell::new(None),
            sync_dir: root.clone(),
            root,
            backup_folder: None,
            backups_inside: None,
            settings_held: Cell::new(false),
            set_aside: RefCell::new(Vec::new()),
            open_held: RefCell::new(None),
            taken: RefCell::new(Vec::new()),
            releasing: RefCell::new(Vec::new()),
            mark_failed: Cell::new(false),
            counters_unread: RefCell::new(Vec::new()),
        }
    }

    /// Backup files go into `folder`.
    #[cfg(test)]
    pub(super) fn with_backup_folder(self, folder: impl Into<PathBuf>) -> Self {
        Self {
            backup_folder: Some(folder.into()),
            ..self
        }
    }

    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        write_whole(&self.root, name, bytes)
    }

    /// Every counter stored that can be read, by what it counts: none
    /// where there is no file of them yet, and nothing where the file is
    /// there and could not be read just then.
    fn load_all_counters(&self) -> Option<Counters> {
        match fs::read(self.root.join(COUNTERS)) {
            Ok(raw) => Some(read_counters(&raw)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Some(Counters::default()),
            Err(err) => {
                eprintln!("could not read the auto-level counters: {err}");
                None
            }
        }
    }

    /// Change the stored counters, each as it is stored, read afresh just
    /// before they are written, so that what another copy of the app stored
    /// meanwhile is kept, and so is a counter this build cannot read, one a
    /// later build wrote in a shape of its own, until it is cleared. A file
    /// that holds no counters at all is set aside beside it first rather
    /// than written over; one that cannot be read, or set aside, is left as
    /// it is.
    fn update_counters(&self, change: impl FnOnce(&mut StoredCounters)) {
        let mut stored = match fs::read(self.root.join(COUNTERS)) {
            Ok(raw) => match stored_counters(&raw) {
                Some(stored) => stored,
                None => {
                    if let Err(err) = self.write(&aside_name(&self.root, "auto_adjust"), &raw) {
                        eprintln!(
                            "could not set aside auto-level counters that could not be read: {err}"
                        );
                        return;
                    }
                    StoredCounters::new()
                }
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => StoredCounters::new(),
            Err(err) => {
                eprintln!("could not read the auto-level counters: {err}");
                return;
            }
        };
        change(&mut stored);
        if let Ok(raw) = serde_json::to_vec_pretty(&stored) {
            let _ = self.write(COUNTERS, &raw);
        }
    }

    /// Move a file that cannot be read, `stem`.json at `path`, out of the
    /// way of the next save ([`move_aside`]).
    fn set_aside(&self, path: &Path, stem: &str) -> Option<String> {
        move_aside(&self.root, path, stem)
    }

    /// Where the user can find `name`, a file of the store's ([`shown`]).
    fn shown(&self, name: &str) -> Option<String> {
        shown(&self.root, name)
    }
}

/// Where sync keeps what it keeps, for a store under `root`: the store's
/// own folder, but on Android, `dust/` in the app's folder that Android's
/// Auto Backup leaves out (`Context.getNoBackupFilesDir()`), where it can
/// be asked for. A data folder set by hand (`DUST_DATA_DIR`) keeps it too.
fn sync_dir_for(root: &Path) -> PathBuf {
    #[cfg(all(target_os = "android", not(test)))]
    {
        if std::env::var_os("DUST_DATA_DIR").is_none()
            && let Some(no_backup) = super::android::no_backup_dir()
        {
            return no_backup.join("dust");
        }
    }
    root.to_path_buf()
}

/// Write `name` in `dir` whole or not at all, as [`write_whole`] does, for
/// the user alone to read: what sync keeps holds the key to the synced copy
/// and the sign-in. The file is the user's alone before anything is written
/// in it.
fn write_private(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = temporary(dir, name);
    let written = (|| {
        let mut file = private_file(&tmp)?;
        file.write_all(bytes)?;
        flush(&file)?;
        // Closed before it takes its name: on Windows no one else may open
        // it while it is open, and another copy reads what sync keeps.
        drop(file);
        fs::rename(&tmp, dir.join(name))
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written?;
    sync_dir(dir)
}

/// Try the lock that the file `name` in `dir` is, made there where it is
/// not. The system holds a file's lock for whoever opened it, and lets go of
/// it as the file is closed, or as the process that opened it ends, however
/// it ends. A lock file is never deleted: a copy deleting one could do so
/// under another that has it open and locked, while a third made it anew and
/// locked that, and two copies would hold the lock at once. It holds nothing.
fn lock_file(dir: &Path, name: &str) -> Locking {
    let opened = fs::create_dir_all(dir).and_then(|()| {
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(name))
    });
    let file = match opened {
        Ok(file) => file,
        Err(err) => {
            eprintln!("{} cannot be locked: {err}", dir.join(name).display());
            return Locking::Unlockable;
        }
    };
    match file.try_lock() {
        Ok(()) => Locking::Held(LockHeld::new(file)),
        Err(fs::TryLockError::WouldBlock) => Locking::Busy,
        // A volume that takes no lock, as some network shares do not.
        Err(fs::TryLockError::Error(err)) => {
            eprintln!("{} cannot be locked: {err}", dir.join(name).display());
            Locking::Unlockable
        }
    }
}

/// The file at `path`, made empty, that the user alone can read and write:
/// one already there is made so too.
#[cfg(unix)]
fn private_file(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

/// On Windows, the same by the file's access list, set while the file is
/// still empty: the account the app runs as alone may open it, and it
/// inherits nothing from its folder ([`super::acl`]). The file is made new,
/// never one already there, which another account could have made to be
/// written into, and no one else may open it while it is open, so no one
/// opens it in the moment before its list is set. Where the list cannot be
/// set, as on a volume that keeps none (FAT) or a share that will not take
/// one, the file is made as any other is, new all the same, with its
/// folder's list, and the log says why: sync goes on as before.
#[cfg(windows)]
fn private_file(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    let new = |access: Option<u32>| {
        let mut options = fs::OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            .share_mode(super::acl::SHARED_TO_DELETE_ALONE);
        if let Some(access) = access {
            options.access_mode(access);
        }
        options.open(path)
    };
    let file = match new(Some(super::acl::OPENED_TO_SET_ACCESS)) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            eprintln!(
                "{} keeps its folder's access list, as it could not be opened to change it: {err}",
                path.display()
            );
            return new(None);
        }
        Err(err) => return Err(err),
    };
    if let Err(err) = super::acl::keep_to_the_user(&file) {
        eprintln!("{} keeps its folder's access list: {err}", path.display());
    }
    Ok(file)
}

/// Elsewhere, as any other file is made.
#[cfg(not(any(unix, windows)))]
fn private_file(path: &Path) -> io::Result<fs::File> {
    fs::File::create(path)
}

/// The auto-level counters, by what each counts ([`CountersKey`]).
type Counters = std::collections::BTreeMap<String, AutoLevelCounters>;

/// The auto-level counters as they are stored, by what each counts, each
/// as it was written.
type StoredCounters = serde_json::Map<String, serde_json::Value>;

/// The counters `raw` holds, each as it was written: none where it holds
/// no counters at all.
fn stored_counters(raw: &[u8]) -> Option<StoredCounters> {
    let raw = unmarked(std::str::from_utf8(raw).ok()?);
    match serde_json::from_str(raw) {
        Ok(serde_json::Value::Object(stored)) => Some(stored),
        _ => None,
    }
}

/// Stored counters, each that can still be read: one bad entry costs that
/// one alone.
fn read_counters(raw: &[u8]) -> Counters {
    stored_counters(raw)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(key, value)| Some((key, serde_json::from_value(value).ok()?)))
        .collect()
}

/// Where backup files go. On a computer: Downloads, or failing that
/// Documents, or home. On an iPhone: the app's Documents, which its
/// Info.plist shows in the Files app (Dioxus.toml). Android has a folder of
/// its own only through the media store ([`super::android`]).
fn backup_folder() -> Option<PathBuf> {
    if cfg!(target_os = "android") {
        return None;
    }
    if cfg!(target_os = "ios") {
        return dirs::document_dir();
    }
    dirs::download_dir()
        .or_else(dirs::document_dir)
        .or_else(dirs::home_dir)
}

/// How the user moves a backup file out of the app, where this build saves
/// it inside the app ([`Store::backups_inside_app`]): with the Files app on
/// an iPhone, a file manager on Android before 10.
fn backups_inside_app() -> Option<&'static str> {
    if cfg!(target_os = "ios") {
        return Some("with the Files app, to iCloud Drive or another app,");
    }
    #[cfg(all(target_os = "android", not(test)))]
    if super::android::backups_inside_app() {
        return Some("with a file manager, to Download say,");
    }
    None
}

impl Store for DesktopStore {
    fn load_theme(&self) -> String {
        fs::read_to_string(self.root.join(THEME))
            .map(|raw| raw.trim().to_string())
            .unwrap_or_default()
    }

    fn save_theme(&self, theme: &str) {
        let _ = self.write(THEME, theme.as_bytes());
    }

    fn tutorial_done(&self) -> bool {
        self.root.join(TUTORIAL).exists()
    }

    fn mark_tutorial_done(&self) {
        let _ = self.write(TUTORIAL, b"done");
    }

    fn told_of_paddle_keys(&self) -> bool {
        self.root.join(TOLD_OF_PADDLE_KEYS).exists()
    }

    fn mark_told_of_paddle_keys(&self) {
        let _ = self.write(TOLD_OF_PADDLE_KEYS, b"told");
    }

    /// A settings file that does not read at all, edited by hand and left
    /// with a stray comma say, is set aside before the defaults the app goes
    /// on with are written over it; until it is, nothing is. It used to read
    /// as no settings at all, and the first change made went over it.
    fn read_settings(&self) -> Option<TrainingSettings> {
        self.settings_held.set(false);
        let path = self.root.join(SETTINGS);
        let raw = match fs::read(&path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
            Err(err) => {
                eprintln!("could not read the settings: {err}");
                self.settings_held.set(true);
                return None;
            }
        };
        let settings = std::str::from_utf8(&raw).ok().and_then(read_settings_from);
        if settings.is_none() {
            match self.set_aside(&path, "settings") {
                Some(name) => self.set_aside.borrow_mut().push(SetAside::Settings {
                    kept: self.shown(&name),
                }),
                None => self.settings_held.set(true),
            }
        }
        settings
    }

    fn write_settings(&self, settings: &TrainingSettings) -> Result<(), String> {
        if self.settings_held.get() {
            return Err(SETTINGS_HELD.into());
        }
        // Pretty, as the one file somebody might open and edit by hand.
        let raw = serde_json::to_vec_pretty(settings).map_err(|err| err.to_string())?;
        self.write(SETTINGS, &raw).map_err(|err| err.to_string())
    }

    fn take_set_aside(&self) -> Vec<SetAside> {
        std::mem::take(&mut self.set_aside.borrow_mut())
    }

    /// A run that could not be read just then reads as none, and is noted
    /// ([`Self::counters_unread`]): what is counted on from it is not
    /// stored over the run as it is kept.
    fn load_auto_counters(&self, key: &CountersKey) -> AutoLevelCounters {
        let read = self.load_all_counters();
        let mut unread = self.counters_unread.borrow_mut();
        unread.retain(|unread| unread != key.as_str());
        match read {
            Some(counters) => counters.get(key.as_str()).copied().unwrap_or_default(),
            None => {
                unread.push(key.as_str().to_string());
                AutoLevelCounters::default()
            }
        }
    }

    fn every_auto_counter(&self) -> Vec<(CountersKey, AutoLevelCounters)> {
        self.load_all_counters()
            .unwrap_or_default()
            .into_iter()
            .map(|(key, counters)| (CountersKey::named(key), counters))
            .collect()
    }

    fn save_auto_counters(&self, key: &CountersKey, counters: AutoLevelCounters) {
        // Counted on from a run that could not be read, and so from none:
        // the run as it is kept stays, one session short, rather than
        // start over.
        let mut unread = self.counters_unread.borrow_mut();
        if let Some(at) = unread.iter().position(|unread| unread == key.as_str()) {
            unread.swap_remove(at);
            return;
        }
        drop(unread);
        let Ok(written) = serde_json::to_value(counters) else {
            return;
        };
        self.update_counters(|stored| {
            // Over what it held, so what a later build added to it stays.
            let held = stored.remove(key.as_str());
            stored.insert(key.as_str().to_string(), over_stored(written, held));
        });
    }

    fn clear_auto_counters(&self, keys: &[CountersKey]) {
        self.update_counters(|stored| {
            for key in keys {
                stored.remove(key.as_str());
            }
        });
    }

    fn load_sending(&self) -> Option<String> {
        fs::read_to_string(self.root.join(SENDING)).ok()
    }

    fn save_sending(&self, record: &str) -> bool {
        self.write(SENDING, record.as_bytes()).is_ok()
    }

    fn last_backup(&self) -> Option<u64> {
        fs::read_to_string(self.root.join(LAST_BACKUP))
            .ok()
            .and_then(|raw| raw.trim().parse().ok())
    }

    fn mark_backup(&self, at: u64) {
        let _ = self.write(LAST_BACKUP, at.to_string().as_bytes());
    }

    fn saves_backups(&self) -> bool {
        cfg!(all(target_os = "android", not(test))) || self.backup_folder.is_some()
    }

    fn backups_inside_app(&self) -> Option<&'static str> {
        self.backups_inside
    }

    fn outgrows_device_backup(&self) -> bool {
        outgrows_device_backup(self.history.bytes(), cfg!(target_os = "android"))
    }

    /// Written on the history's own thread, a session at a time as each
    /// is read from its file: however long the history, it is never held
    /// whole, here or on the way to Android's Downloads. Where the files
    /// cannot all be read, nothing is saved, and the backup is wanted again
    /// holding what the app does ([`NotSaved::Unread`]).
    fn save_backup(&self, name: &str, backup: BackupFile) -> BackupSaving {
        let name = name.to_string();
        #[cfg(all(target_os = "android", not(test)))]
        let saving = self.history.ask(move |files| {
            super::android::save_backup(&name, |out| files.stream_backup(&backup, out))
        });
        #[cfg(not(all(target_os = "android", not(test))))]
        let saving = {
            let Some(folder) = self.backup_folder.clone() else {
                return Box::pin(std::future::ready(Err(NotSaved::Failed(
                    "there is no folder to put it in".into(),
                ))));
            };
            self.history.ask(move |files| {
                save_in_folder(&folder, &name, |out| files.stream_backup(&backup, out))
            })
        };
        Box::pin(async move {
            saving
                .await
                .unwrap_or_else(|| {
                    Err(NotSaved::Failed(
                        "the history's files could not be reached".into(),
                    ))
                })
                .map(|(place, backed)| super::saved_as(&place, backed))
        })
    }

    /// Written unsynced: it is only a mark, and no group waits on it. Each
    /// write is whole, so a copy killed as it writes what its session has
    /// done so far leaves the mark as it was before or after, never half of
    /// one; one a power cut leaves empty still tells of a session cut off
    /// ([`CutOff::Unread`]). Once it is written, or gone, the marks of
    /// sessions cut off whose sessions it carries go
    /// ([`Self::release_carried`]).
    fn mark_open(&self, open: Option<OpenSession>) {
        let mut held = self.open_held.borrow_mut();
        match open {
            Some(open) => {
                let (mark, new) = match held.take() {
                    Some(mark) => (mark, false),
                    None => match self.new_mark() {
                        Some(mark) => (mark, true),
                        None => {
                            self.mark_failed.set(true);
                            return;
                        }
                    },
                };
                let written = serde_json::to_vec(&open)
                    .map_err(io::Error::other)
                    .and_then(|raw| self.write_mark(&mark.id, &raw));
                self.mark_failed.set(written.is_err());
                // A mark that will not take what its session has done since
                // keeps what it held.
                if written.is_ok() || !new {
                    *held = Some(mark);
                } else {
                    self.unmark(mark);
                }
            }
            None => {
                if let Some(mark) = held.take() {
                    self.unmark(mark);
                }
                self.mark_failed.set(false);
            }
        }
        drop(held);
        self.release_carried();
    }

    fn take_cut_off(&self) -> CutOffTaking {
        Box::pin(std::future::ready(self.cut_off()))
    }

    /// Those `left` are let go of there and then, their files left as they
    /// are; those `carried` go once this copy's mark is on the disk for
    /// good ([`Self::release_carried`]): there and then too, but where its
    /// mark could not be written, as they wait for a write that is.
    fn release_cut_off(&self, carried: Vec<MarkId>, left: Vec<MarkId>) -> Pending<()> {
        {
            let named = |ids: &[MarkId], mark: &HeldMark| ids.iter().any(|id| id.name() == mark.id);
            let mut taken = self.taken.borrow_mut();
            // Dropped, and with them their locks.
            taken.retain(|mark| !named(&left, mark));
            let (going, kept): (Vec<HeldMark>, Vec<HeldMark>) = std::mem::take(&mut *taken)
                .into_iter()
                .partition(|mark| named(&carried, mark));
            *taken = kept;
            self.releasing.borrow_mut().extend(going);
        }
        self.release_carried();
        done(())
    }

    /// While the history read as the app started is still on its way from
    /// the history's thread ([`preload`]), how far it has come: asked of
    /// nothing on the disk, and without waiting for the read. None once it
    /// is in, held for the first load to take at once, and none where no
    /// read was started, as the first load then reads it then and there.
    fn history_progress(&self) -> Option<HistoryProgress> {
        let arrived = self
            .loading
            .borrow_mut()
            .as_mut()
            .is_none_or(Loading::arrived);
        (!arrived).then(|| self.history.progress())
    }

    /// The history read as the app started, once it is; or read now.
    fn load_history(&self) -> HistoryLoad {
        let started = self.loading.borrow_mut().take();
        match started {
            Some(loading) => loading.wait(),
            None => self.history.load(),
        }
    }

    /// Made on the history's own thread, after whatever was asked before.
    fn change_history(&self, change: HistoryChange) -> Pending<HistorySaved> {
        self.history.apply(change)
    }

    fn history_listing(&self) -> Pending<Option<Vec<RecordId>>> {
        self.history.listing()
    }

    fn read_records(&self, ids: Vec<RecordId>) -> Pending<Vec<Result<Record, Unopened>>> {
        self.history.read(ids)
    }

    fn deletions(&self, ids: Vec<RecordId>) -> Pending<Option<Deletions>> {
        self.history.deletions(ids)
    }

    fn deleted_sessions(&self, ids: Vec<RecordId>) -> Pending<Option<Vec<(RecordId, SessionKey)>>> {
        self.history.deleted_sessions(ids)
    }

    fn deleted_keys(&self, keys: Vec<SessionKey>) -> Pending<Option<Vec<SessionKey>>> {
        self.history.deleted_keys(keys)
    }

    fn still_unread(&self, ids: Vec<RecordId>) -> Pending<Vec<HistoryNotice>> {
        self.history.still_unread(ids)
    }

    fn load_sync(&self) -> Option<String> {
        fs::read_to_string(self.sync_dir.join(SYNC)).ok()
    }

    fn sync_cleared(&self) -> bool {
        matches!(
            fs::metadata(self.sync_dir.join(SYNC)),
            Err(err) if err.kind() == io::ErrorKind::NotFound
        )
    }

    fn save_sync(&self, state: Option<&str>) -> Result<(), String> {
        let path = self.sync_dir.join(SYNC);
        match state {
            Some(state) => {
                fs::create_dir_all(&self.sync_dir).map_err(|err| err.to_string())?;
                write_private(&self.sync_dir, SYNC, state.as_bytes()).map_err(|err| err.to_string())
            }
            // Gone from the folder for good, as what is written is there
            // for good: it holds the key and what signs in.
            None => match fs::remove_file(&path) {
                Ok(()) => sync_dir(&self.sync_dir).map_err(|err| err.to_string()),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(err.to_string()),
            },
        }
    }

    fn history_changed(&self) -> bool {
        self.history.changed()
    }

    /// A file of its own for each lock, beside what sync keeps
    /// ([`Lock::file_name`]), answered at once.
    fn try_lock(&self, lock: Lock) -> Pending<Locking> {
        done(lock_file(&self.sync_dir, lock.file_name()))
    }

    fn flush_history(&self) {
        if !self.history.flush(FLUSH_WITHIN) {
            eprintln!("the app closed before the history was all written");
        }
    }
}

impl DesktopStore {
    fn mark_path(&self, id: &str, extension: &str) -> PathBuf {
        self.root.join(OPEN).join(format!("{id}.{extension}"))
    }

    /// A mark of this copy's own, its lock held.
    ///
    /// The lock file is made, and locked, under a name no look reads, and
    /// only then put where looks find it. Made there and locked after, a
    /// copy looking for marks in between found it unheld, took it for one
    /// cut off, and deleted it from under this copy, whose session then had
    /// no mark at all.
    fn new_mark(&self) -> Option<HeldMark> {
        fs::create_dir_all(self.root.join(OPEN)).ok()?;
        let id = format!("{:016x}", crate::time::seed_rng());
        let making = self.mark_path(&id, "making");
        let lock = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&making)
            .ok()?;
        // A rename keeps the file, and the lock held on it.
        let placed =
            lock.try_lock().is_ok() && fs::rename(&making, self.mark_path(&id, "lock")).is_ok();
        if !placed {
            let _ = fs::remove_file(&making);
            return None;
        }
        Some(HeldMark { id, lock })
    }

    /// Write what mark `id` says, whole: under a name no look reads, then
    /// renamed into place over what it said before.
    fn write_mark(&self, id: &str, raw: &[u8]) -> io::Result<()> {
        let writing = self.mark_path(id, "writing");
        fs::write(&writing, raw)?;
        fs::rename(&writing, self.mark_path(id, "json"))
    }

    /// The mark gone, and its lock let go once it is.
    fn unmark(&self, mark: HeldMark) {
        let _ = fs::remove_file(self.mark_path(&mark.id, "writing"));
        let _ = fs::remove_file(self.mark_path(&mark.id, "json"));
        let _ = fs::remove_file(self.mark_path(&mark.id, "lock"));
        drop(mark.lock);
    }

    /// Every mark no copy holds, taken and held: what each tells of is read
    /// under its lock, so a copy that has just marked its session is never
    /// taken for one cut off, and the mark is left where it is, its lock
    /// held, until this copy lets go of it ([`Store::release_cut_off`]). A
    /// copy that stops first lets go of its lock as it stops, and the next
    /// look takes the mark again; until then, any other copy's look, of
    /// this build or an earlier one, finds it held and leaves it be.
    fn cut_off(&self) -> Vec<TakenMark> {
        let mine = self.open_held.borrow().as_ref().map(|mark| mark.id.clone());
        let Ok(marks) = fs::read_dir(self.root.join(OPEN)) else {
            return Vec::new();
        };
        let mut cut = Vec::new();
        for entry in marks.flatten() {
            let path = entry.path();
            let Some(id) = mark_id(&path) else {
                continue;
            };
            if mine.as_ref() == Some(&id) || self.took(&id) {
                continue;
            }
            let Ok(lock) = fs::OpenOptions::new().write(true).open(&path) else {
                continue;
            };
            // Held: another copy is running it, or took it.
            if lock.try_lock().is_err() {
                continue;
            }
            let mark = HeldMark { id, lock };
            match fs::read(self.mark_path(&mark.id, "json")) {
                Ok(raw) => {
                    cut.push(TakenMark {
                        id: MarkId::new(mark.id.clone()),
                        cut: CutOff::read(&raw),
                    });
                    self.taken.borrow_mut().push(mark);
                }
                // Made, and never written, as a copy that stopped as it
                // made its mark leaves it: it tells of nothing.
                Err(err) if err.kind() == io::ErrorKind::NotFound => self.unmark(mark),
                // Not to be read just now: left, for the next look.
                Err(_) => {}
            }
        }
        cut
    }

    /// Whether this copy took the mark `id`, and holds it still.
    fn took(&self, id: &str) -> bool {
        let named = |mark: &HeldMark| mark.id == id;
        self.taken.borrow().iter().any(named) || self.releasing.borrow().iter().any(named)
    }

    /// Take away the marks of sessions cut off that this copy let go of as
    /// carried ([`Store::release_cut_off`]), once its own mark, which holds
    /// their sessions, is on the disk for good: written unsynced, as every
    /// mark is, it may not be there yet, and a power cut would leave their
    /// sessions in no mark at all. Not while its own mark could not be
    /// written as it was last asked to be: they wait for one that is, or for
    /// it to go, as it does once there is nothing left for it to carry.
    fn release_carried(&self) {
        if self.releasing.borrow().is_empty() || self.mark_failed.get() {
            return;
        }
        if let Some(own) = self.open_held.borrow().as_ref()
            && let Err(err) = self.mark_durable(&own.id)
        {
            eprintln!("could not make this copy's mark safe on the disk: {err}");
            return;
        }
        for mark in self.releasing.take() {
            self.unmark(mark);
        }
    }

    /// Make mark `id`, as it was last written, as durable as the data it
    /// names ([`flush`], [`sync_dir`]).
    fn mark_durable(&self, id: &str) -> io::Result<()> {
        let written = fs::OpenOptions::new()
            .write(true)
            .open(self.mark_path(id, "json"))?;
        flush(&written)?;
        sync_dir(&self.root.join(OPEN))
    }
}

/// The id of the mark whose lock file is at `path`: none for any other file.
fn mark_id(path: &Path) -> Option<String> {
    if path.extension()? != "lock" {
        return None;
    }
    Some(path.file_stem()?.to_str()?.to_string())
}

/// Save a backup file in `folder`, written by `write` ([`save_streamed`]),
/// and say where it went, in words for the user, and what it holds.
#[cfg_attr(all(target_os = "android", not(test)), allow(dead_code))]
fn save_in_folder(
    folder: &Path,
    name: &str,
    write: impl FnOnce(&mut dyn Write) -> Result<BackedUp, NotSaved>,
) -> Result<(String, BackedUp), NotSaved> {
    let (name, backed) = save_streamed(folder, name, write)?;
    let place = if cfg!(target_os = "ios") {
        format!("{name}, in the Files app, in Dust's folder")
    } else {
        folder.join(name).display().to_string()
    };
    Ok((place, backed))
}

/// The package an Android process runs: the first entry of
/// `/proc/self/cmdline`.
#[cfg(any(target_os = "android", test))]
fn package_from_cmdline(raw: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let name = text.split('\0').next()?.trim();
    // Some processes are named `<package>:<process>`; the data dir is the package.
    let name = name.split(':').next()?;
    let valid = !name.is_empty()
        && name.contains('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_');
    valid.then(|| name.to_string())
}

/// The Android user a process runs as, from its `/proc/self/status`: its
/// uid over the 100 000 uids each user has.
#[cfg(any(target_os = "android", test))]
fn android_user_from_status(status: &str) -> Option<u32> {
    let uid = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))?
        .split_whitespace()
        .next()?
        .parse::<u32>()
        .ok()?;
    Some(uid / 100_000)
}

/// The folder Android gives `package` for its own files, as `user`, where
/// it cannot be asked of Android itself.
#[cfg(any(target_os = "android", test))]
fn android_files_dir_of(user: u32, package: &str) -> PathBuf {
    PathBuf::from(format!("/data/user/{user}/{package}/files"))
}

/// Android hands an app no `HOME`, so `dirs` has nothing to work from. The
/// store goes in the app's own files folder, which Android names for the
/// user the app runs as: the phone's owner, a work profile, another user,
/// Private Space and a cloned app each have their own, and only the
/// owner's is under `/data/data`. It is asked of Android itself
/// ([`super::android::files_dir`]); failing that, it is worked out from the
/// process, the package from `/proc/self/cmdline` and the user from its uid.
#[cfg(target_os = "android")]
fn android_data_dir() -> Option<PathBuf> {
    #[cfg(not(test))]
    let asked = super::android::files_dir();
    #[cfg(test)]
    let asked = None;
    let files = asked.or_else(|| {
        let package = package_from_cmdline(&fs::read("/proc/self/cmdline").ok()?)?;
        let user = android_user_from_status(&fs::read_to_string("/proc/self/status").ok()?)?;
        Some(android_files_dir_of(user, &package))
    })?;
    let dir = files.join("dust");
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Where a desktop build keeps its files. `DUST_DATA_DIR` overrides it, which
/// is what a portable install or a test run uses.
fn data_dir() -> PathBuf {
    data_dir_from(std::env::var_os("DUST_DATA_DIR"))
}

/// The same, with the override passed in rather than read from the process
/// environment — which a test may not change while other threads run.
fn data_dir_from(overridden: Option<std::ffi::OsString>) -> PathBuf {
    if let Some(dir) = overridden.filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    #[cfg(target_os = "android")]
    if let Some(dir) = android_data_dir() {
        return dir;
    }
    under_data_dir(dirs::data_dir())
}

/// `dust` in the platform's data folder `data`. With none, it goes in the
/// temporary folder, a whole path of its own, rather than in the folder the
/// app happened to start in, which on a phone is the root, `/`, where
/// nothing can be written.
fn under_data_dir(data: Option<PathBuf>) -> PathBuf {
    data.unwrap_or_else(std::env::temp_dir).join("dust")
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::persist::Deleted;
    use crate::persist::backup::{read_backup, read_backup_as_0_16_2, write_backup};
    use crate::persist::files::SESSIONS;
    use crate::persist::record::{RecordId, records_for_blob};
    use crate::persist::tests::{every_setting_moved, session};
    use crate::persist::worker::wait;
    use cw_core::SessionResult;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A scratch directory that cleans up after itself.
    pub(crate) struct TempDir(pub(crate) PathBuf);

    impl TempDir {
        pub(crate) fn new(name: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("dust-test-{}-{name}-{unique}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            Self(path)
        }

        /// Whether a folder's permissions, taken away, hold whoever runs
        /// the tests to them: they hold no one running as root, who may
        /// write wherever they like, so a test of a folder that will not
        /// take a change has nothing to try there.
        #[cfg(unix)]
        pub(crate) fn permissions_hold() -> bool {
            use std::os::unix::fs::PermissionsExt;
            let probe = Self::new("permissions");
            fs::create_dir_all(&probe.0).unwrap();
            fs::set_permissions(&probe.0, fs::Permissions::from_mode(0o555)).unwrap();
            let held = fs::write(probe.0.join("probe"), "").is_err();
            fs::set_permissions(&probe.0, fs::Permissions::from_mode(0o755)).unwrap();
            held
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            // A test that took a folder's permissions away, and failed
            // before it gave them back, still leaves nothing behind.
            #[cfg(unix)]
            given_back(&self.0);
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Give back the permissions of `dir`, and of every folder in it.
    #[cfg(unix)]
    fn given_back(dir: &Path) {
        use std::os::unix::fs::PermissionsExt;
        if fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir()) {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o755));
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                given_back(&entry.path());
            }
        }
    }

    fn store(name: &str) -> (TempDir, DesktopStore) {
        let dir = TempDir::new(name);
        let store = DesktopStore::at(dir.0.clone());
        (dir, store)
    }

    /// The files in the store's directory, by name.
    fn files(dir: &TempDir) -> Vec<String> {
        names(&dir.0)
    }

    /// The files in `dir`, by name.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn open_at(started_at: u64) -> OpenSession {
        OpenSession::starting(false, started_at)
    }

    /// What each mark taken tells of.
    fn cuts(taken: &[TakenMark]) -> Vec<CutOff> {
        taken.iter().map(|taken| taken.cut.clone()).collect()
    }

    /// The id of the mark `store` holds of its own.
    fn own_id(store: &DesktopStore) -> String {
        let id = store
            .open_held
            .borrow()
            .as_ref()
            .map(|mark| mark.id.clone());
        id.expect("marked")
    }

    /// What a change came to: the files make every change then and there.
    fn now<T>(mut pending: Pending<T>) -> T {
        let mut asked = std::task::Context::from_waker(std::task::Waker::noop());
        match pending.as_mut().poll(&mut asked) {
            std::task::Poll::Ready(value) => value,
            std::task::Poll::Pending => panic!("not done"),
        }
    }

    /// Store `sessions`, oldest first, each a record, as the app stores
    /// them.
    fn store_sessions(store: &DesktopStore, sessions: &[SessionResult]) -> HistorySaved {
        now(store.change_history(HistoryChange {
            put: records_for_blob(sessions),
            ..HistoryChange::default()
        }))
    }

    /// Every session the store holds, in the order of the history.
    fn stored(store: &DesktopStore) -> Vec<SessionResult> {
        store
            .load_history()
            .sessions
            .into_iter()
            .map(|(_, session)| session)
            .collect()
    }

    /// Each copy of the app marks its own session. One a copy is still
    /// running is left to it, one whose copy stopped is told of once, and
    /// one that ended is never told of.
    #[test]
    fn a_session_is_told_of_once_and_only_when_its_copy_stopped_under_it() {
        let (dir, first) = store("open");
        let second = DesktopStore::at(dir.0.clone());
        first.mark_open(Some(open_at(1)));
        second.mark_open(Some(open_at(2)));
        assert_eq!(first.cut_off(), [], "the other is still running");
        assert_eq!(second.cut_off(), []);

        // The first ends its own, and leaves the second's be.
        first.mark_open(None);
        assert_eq!(first.cut_off(), []);

        // The second stops under its session: a copy open all along is told,
        // once, and so would the next to open have been.
        drop(second);
        let third = DesktopStore::at(dir.0.clone());
        let taken = first.cut_off();
        assert_eq!(cuts(&taken), [CutOff::Marked(open_at(2))]);
        assert_eq!(third.cut_off(), [], "told of once");
        assert_eq!(first.cut_off(), [], "and held by the copy that took it");
        // Carried by the first, which has no mark of its own: the history
        // holds what it carried.
        let carried = taken.into_iter().map(|taken| taken.id).collect();
        now(first.release_cut_off(carried, Vec::new()));
        let left = fs::read_dir(dir.0.join(OPEN)).unwrap().count();
        assert_eq!(left, 0, "nothing left behind");
    }

    /// A mark's lock file is where looks find it only once its lock is
    /// held, and nothing it was made under is left behind.
    #[test]
    fn a_mark_is_found_only_with_its_lock_held() {
        let (dir, store) = store("open-held");
        store.mark_open(Some(open_at(1)));
        let id = store
            .open_held
            .borrow()
            .as_ref()
            .map(|mark| mark.id.clone());
        let id = id.expect("marked");
        let mut left: Vec<String> = fs::read_dir(dir.0.join(OPEN))
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, [format!("{id}.json"), format!("{id}.lock")]);
        let lock = fs::OpenOptions::new()
            .write(true)
            .open(store.mark_path(&id, "lock"))
            .unwrap();
        assert!(
            lock.try_lock().is_err(),
            "the lock was let go of on the way"
        );
        assert_eq!(DesktopStore::at(dir.0.clone()).cut_off(), []);
    }

    /// What a session has done so far goes into its mark, again and again
    /// as it goes, each time whole and with nothing left beside it; a copy
    /// that stops under the session leaves it for the next, which reads it
    /// back as it was last written.
    #[test]
    fn a_mark_keeps_what_its_session_did_so_far() {
        let (dir, cut) = store("open-so-far");
        cut.mark_open(Some(open_at(1)));
        for groups in 1..=3 {
            let mut result = SessionResult::empty_for_test();
            result.groups = vec![
                cw_core::GroupResult {
                    sent: "KM".into(),
                    received: "KM".into(),
                    correct: true,
                };
                groups
            ];
            let so_far = crate::persist::SoFar {
                result,
                settings: Some(TrainingSettings::default()),
            };
            cut.mark_open(Some(OpenSession {
                so_far: Some(Box::new(so_far)),
                ..open_at(1)
            }));
        }
        let id = cut.open_held.borrow().as_ref().map(|mark| mark.id.clone());
        let id = id.expect("marked");
        let mut left: Vec<String> = fs::read_dir(dir.0.join(OPEN))
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, [format!("{id}.json"), format!("{id}.lock")]);
        drop(cut);
        let cut = DesktopStore::at(dir.0.clone()).cut_off();
        let so_far = cut
            .first()
            .and_then(|taken| taken.cut.so_far())
            .expect("kept");
        assert_eq!(so_far.result.groups.len(), 3);
        assert_eq!(so_far.settings, Some(TrainingSettings::default()));
    }

    /// A mark a power cut left empty still says a session was cut off.
    #[test]
    fn an_unreadable_mark_still_tells_of_a_session_cut_off() {
        let (dir, cut) = store("open-unread");
        cut.mark_open(Some(open_at(1)));
        let id = cut.open_held.borrow().as_ref().map(|mark| mark.id.clone());
        fs::write(cut.mark_path(&id.expect("marked"), "json"), b"").unwrap();
        drop(cut);
        let next = DesktopStore::at(dir.0.clone());
        assert_eq!(cuts(&next.cut_off()), [CutOff::Unread]);
    }

    /// A mark whose text cannot be read just now, though it is there, is
    /// left where it is, and the next look takes it once it reads. It used
    /// to be deleted unread as it was taken, and what it carried with it.
    #[test]
    fn a_mark_whose_text_cannot_be_read_now_is_left_for_the_next_look() {
        let (dir, cut) = store("open-unreadable-now");
        cut.mark_open(Some(open_at(7)));
        let id = own_id(&cut);
        drop(cut);
        let next = DesktopStore::at(dir.0.clone());
        let (json, lock) = (next.mark_path(&id, "json"), next.mark_path(&id, "lock"));
        let said = fs::read(&json).unwrap();
        // A folder where its text is: the read fails, though the mark is
        // there.
        fs::remove_file(&json).unwrap();
        fs::create_dir(&json).unwrap();
        assert_eq!(now(next.take_cut_off()), [], "not to be read now");
        assert!(lock.exists(), "left where it is");
        drop(next);

        fs::remove_dir(&json).unwrap();
        fs::write(&json, said).unwrap();
        let next = DesktopStore::at(dir.0.clone());
        assert_eq!(
            cuts(&now(next.take_cut_off())),
            [CutOff::Marked(open_at(7))],
            "taken at the next look, once it reads"
        );
    }

    /// A mark a copy took, which that copy stopped under before its own
    /// mark held what the other carried, is found again by the next copy
    /// to look. It used to be deleted as it was taken, and what it carried
    /// was then in no mark at all.
    #[test]
    fn a_mark_taken_by_a_copy_that_stops_before_holding_it_is_found_again() {
        let (dir, cut) = store("open-taken-then-stopped");
        cut.mark_open(Some(open_at(7)));
        drop(cut);
        let took = DesktopStore::at(dir.0.clone());
        assert_eq!(now(took.take_cut_off()).len(), 1, "taken");
        // Stopped before it held anything of it.
        drop(took);
        let next = DesktopStore::at(dir.0.clone());
        let found = now(next.take_cut_off());
        assert_eq!(found.len(), 1, "found again");
        assert_eq!(cuts(&found), [CutOff::Marked(open_at(7))]);
    }

    /// A mark taken as cut off goes once the copy that took it lets go of
    /// it as carried, and its own mark, which holds what it carried, is
    /// written and made safe on the disk: while its own mark would not take
    /// a write, it stays, and it goes with the next write that takes. One
    /// let go of as it was stays, for the next copy to take.
    #[test]
    fn a_mark_carried_goes_once_this_copys_mark_holds_it() {
        let (dir, cut) = store("open-carried");
        cut.mark_open(Some(open_at(1)));
        let cut_id = own_id(&cut);
        drop(cut);
        let other = DesktopStore::at(dir.0.clone());
        other.mark_open(Some(open_at(2)));
        drop(other);

        let took = DesktopStore::at(dir.0.clone());
        took.mark_open(Some(open_at(3)));
        let own = own_id(&took);
        let taken = now(took.take_cut_off());
        let id_of = |at: u64| {
            let taken = taken
                .iter()
                .find(|taken| matches!(&taken.cut, CutOff::Marked(open) if open.started_at == at));
            taken.expect("taken").id.clone()
        };
        let (carried, left) = (id_of(1), id_of(2));
        // Its own mark will not take a write: a folder is in the way of the
        // name it is written under first.
        fs::create_dir(took.mark_path(&own, "writing")).unwrap();
        let carrying = OpenSession {
            unstored: vec![session("2026-10-01")],
            ..open_at(3)
        };
        took.mark_open(Some(carrying.clone()));
        now(took.release_cut_off(vec![carried], vec![left]));
        assert!(
            took.mark_path(&cut_id, "json").exists(),
            "kept, as this copy's mark holds nothing of it"
        );
        let next = DesktopStore::at(dir.0.clone());
        assert_eq!(
            cuts(&now(next.take_cut_off())),
            [CutOff::Marked(open_at(2))],
            "the one let go of as it was, for the next look; the other held"
        );
        drop(next);

        fs::remove_dir(took.mark_path(&own, "writing")).unwrap();
        took.mark_open(Some(carrying.clone()));
        assert!(!took.mark_path(&cut_id, "json").exists(), "gone");
        assert!(!took.mark_path(&cut_id, "lock").exists());
        let next = DesktopStore::at(dir.0.clone());
        assert_eq!(
            cuts(&now(next.take_cut_off())),
            [CutOff::Marked(open_at(2))],
            "the other still there"
        );
        drop(next);
        drop(took);
        assert_eq!(
            cuts(&now(DesktopStore::at(dir.0.clone()).take_cut_off()))
                .into_iter()
                .filter(|cut| *cut == CutOff::Marked(carrying.clone()))
                .count(),
            1,
            "what it carried is in its own mark"
        );
    }

    /// A mark's lock file that cannot be opened to be locked, a folder where
    /// it goes say, or one its copy took away between the look's listing
    /// and the open, is passed over: the look takes every other mark, one
    /// listed after it as well as one before, and leaves it where it is.
    /// The look goes through the folder in the order the disk lists it: by
    /// name, by when each was made, or by a hash of each name, as ext4 does.
    /// So marks and such locks are made in turn until the disk lists one of
    /// the locks before a mark, and a look that stopped at the first lock it
    /// could not open leaves that mark, whatever the order. With two such
    /// locks beside one mark, it was caught only where a hash order happened
    /// to list one of them first.
    #[test]
    fn a_mark_whose_lock_cannot_be_opened_is_passed_over() {
        let dir = TempDir::new("open-lock-unopened");
        let listed = || -> Vec<PathBuf> {
            fs::read_dir(dir.0.join(OPEN))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect()
        };
        // Whether the disk lists the first of `odd` before the last of
        // `marks`.
        let odd_first = |marks: &[PathBuf], odd: &[PathBuf]| {
            let listed = listed();
            let at = |path: &PathBuf| listed.iter().position(|listed| listed == path);
            let first_odd = odd.iter().map(|odd| at(odd).expect("listed")).min();
            let last_mark = marks.iter().map(|mark| at(mark).expect("listed")).max();
            first_odd < last_mark
        };
        let (mut marks, mut odd) = (Vec::new(), Vec::new());
        for n in 1..=64 {
            let cut = DesktopStore::at(dir.0.clone());
            cut.mark_open(Some(open_at(n)));
            marks.push(cut.mark_path(&own_id(&cut), "lock"));
            odd.push(cut.mark_path(&format!("{n:016x}"), "lock"));
            drop(cut);
            fs::create_dir(odd.last().unwrap()).unwrap();
            if odd_first(&marks, &odd) {
                break;
            }
        }
        assert!(
            odd_first(&marks, &odd),
            "one listed before a mark: {:?}",
            listed()
        );
        let next = DesktopStore::at(dir.0.clone());
        let taken = cuts(&now(next.take_cut_off()));
        let made: Vec<CutOff> = (1..=marks.len() as u64)
            .map(|n| CutOff::Marked(open_at(n)))
            .collect();
        assert!(
            taken.len() == made.len() && made.iter().all(|made| taken.contains(made)),
            "every mark beside them taken, {} made: {taken:?}",
            made.len()
        );
        assert!(odd.iter().all(|odd| odd.is_dir()), "left where they are");
    }

    /// Where this copy's mark cannot be made, the marks it took of sessions
    /// cut off stay, though it lets go of them as carried: no mark of its
    /// own holds what they carry. They go once its mark is made.
    #[test]
    fn marks_carried_stay_while_this_copys_mark_cannot_be_made() {
        let (dir, cut) = store("open-unmade");
        cut.mark_open(Some(open_at(1)));
        let cut_id = own_id(&cut);
        drop(cut);
        let took = DesktopStore::at(dir.0.clone());
        let carried: Vec<MarkId> = now(took.take_cut_off())
            .into_iter()
            .map(|taken| taken.id)
            .collect();
        assert_eq!(carried.len(), 1, "taken");
        // The name its mark would be made under is a folder's.
        crate::time::pin_seeds(Some(7));
        let id = format!("{:016x}", crate::time::seed_rng());
        crate::time::pin_seeds(Some(7));
        let making = took.mark_path(&id, "making");
        fs::create_dir(&making).unwrap();
        let carrying = OpenSession {
            unstored: vec![session("2026-10-01")],
            ..open_at(3)
        };
        took.mark_open(Some(carrying.clone()));
        assert!(took.open_held.borrow().is_none(), "no mark of its own");
        now(took.release_cut_off(carried, Vec::new()));
        for extension in ["json", "lock"] {
            assert!(
                took.mark_path(&cut_id, extension).exists(),
                "{extension}: kept, as nothing else holds what it carried"
            );
        }
        fs::remove_dir(&making).unwrap();
        took.mark_open(Some(carrying));
        crate::time::pin_seeds(None);
        assert!(took.open_held.borrow().is_some(), "made");
        for extension in ["json", "lock"] {
            assert!(
                !took.mark_path(&cut_id, extension).exists(),
                "{extension}: gone"
            );
        }
    }

    /// Where this copy's mark, written, cannot be made safe on the disk, the
    /// marks it let go of as carried stay: a power cut could leave what
    /// they carry in no mark at all. They go once a write of its mark is
    /// made safe.
    #[test]
    fn marks_carried_stay_while_this_copys_mark_cannot_be_made_safe() {
        let (dir, cut) = store("open-unsafe");
        cut.mark_open(Some(open_at(1)));
        let cut_id = own_id(&cut);
        drop(cut);
        let took = DesktopStore::at(dir.0.clone());
        let carrying = OpenSession {
            unstored: vec![session("2026-10-01")],
            ..open_at(3)
        };
        took.mark_open(Some(carrying.clone()));
        let own = own_id(&took);
        let carried: Vec<MarkId> = now(took.take_cut_off())
            .into_iter()
            .map(|taken| taken.id)
            .collect();
        assert_eq!(carried.len(), 1, "taken");
        // Its text a folder, it cannot be opened to be flushed.
        let json = took.mark_path(&own, "json");
        let said = fs::read(&json).unwrap();
        fs::remove_file(&json).unwrap();
        fs::create_dir(&json).unwrap();
        now(took.release_cut_off(carried, Vec::new()));
        for extension in ["json", "lock"] {
            assert!(
                took.mark_path(&cut_id, extension).exists(),
                "{extension}: kept, as this copy's mark may not be on the disk"
            );
        }
        fs::remove_dir(&json).unwrap();
        fs::write(&json, said).unwrap();
        took.mark_open(Some(carrying));
        for extension in ["json", "lock"] {
            assert!(
                !took.mark_path(&cut_id, extension).exists(),
                "{extension}: gone"
            );
        }
    }

    /// A store whose history is still being read on its thread, as the one
    /// the app opens on is, says how far the read has come, asked without
    /// waiting on it, so the app's first frame need not wait either; and
    /// once the read is in, says so, and hands the history over at once.
    #[test]
    fn a_store_still_reading_its_history_says_so_without_waiting_on_it() {
        use crate::persist::progress::HistoryProgress;
        use std::time::{Duration, Instant};
        let (dir, files) = store("still-reading");
        let sessions: Vec<SessionResult> = (1..=600)
            .map(|n| SessionResult {
                timestamp: n * 60_000,
                ..session(&format!("day {n}"))
            })
            .collect();
        store_sessions(&files, &sessions);
        drop(files);
        let store = DesktopStore::on_worker_at(dir.0.clone());
        // The history's thread is busy a while before it reads, as with a
        // long history.
        let (go, busy) = std::sync::mpsc::channel::<()>();
        let _busy = store.history.ask(move |_| {
            let _ = busy.recv();
        });
        *store.loading.borrow_mut() = Some(store.history.start_load());
        let asked = Instant::now();
        assert_eq!(
            store.history_progress(),
            Some(HistoryProgress {
                moving: false,
                count: None,
            }),
            "still being read"
        );
        assert!(
            asked.elapsed() < Duration::from_secs(1),
            "asked, not waited on"
        );
        go.send(()).unwrap();
        let given_up = Instant::now() + Duration::from_secs(60);
        while store.history_progress().is_some() {
            assert!(Instant::now() < given_up, "the read never came in");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            store.history.progress(),
            HistoryProgress {
                moving: false,
                count: Some((600, 600)),
            }
        );
        assert_eq!(store.load_history().sessions.len(), 600);
    }

    #[test]
    fn a_fresh_install_reads_back_defaults() {
        let (_dir, store) = store("fresh");
        assert_eq!(store.load_theme(), "");
        assert!(!store.tutorial_done());
        assert_eq!(store.load_settings(), TrainingSettings::default().clamp());
        assert!(stored(&store).is_empty());
        assert_eq!(
            store.load_auto_counters(&CountersKey::of(&TrainingSettings::default())),
            AutoLevelCounters::default()
        );
    }

    #[test]
    fn everything_written_comes_back() {
        let (dir, store) = store("roundtrip");
        store.save_theme("dark");
        assert_eq!(store.load_theme(), "dark");
        store.mark_tutorial_done();
        assert!(store.tutorial_done());
        assert!(
            DesktopStore::at(dir.0.clone()).tutorial_done(),
            "once an install"
        );

        let mut settings = TrainingSettings::default();
        settings.curriculum.num_groups = 7;
        settings.playback.char_wpm_min = 24.0;
        settings.playback.char_wpm_max = 24.0;
        store.save_settings(&settings);
        assert_eq!(store.load_settings().curriculum.num_groups, 7);
        assert_eq!(store.load_settings().playback.char_wpm_min, 24.0);

        assert_eq!(
            store_sessions(&store, &[session("2026-09-01"), session("2026-09-02")]),
            HistorySaved::Stored { kept: 2 }
        );
        let read = stored(&DesktopStore::at(dir.0.clone()));
        assert_eq!(read.len(), 2);
        assert_eq!(read[1].date, "2026-09-02");

        let key = CountersKey::of(&settings);
        let counters = AutoLevelCounters { above: 3, below: 1 };
        store.save_auto_counters(&key, counters);
        assert_eq!(store.load_auto_counters(&key), counters);

        // Counters are kept per level, not shared.
        let mut other = settings.clone();
        other.curriculum.level = settings.curriculum.level + 1;
        assert_eq!(
            store.load_auto_counters(&CountersKey::of(&other)),
            AutoLevelCounters::default()
        );

        store.clear_auto_counters(std::slice::from_ref(&key));
        assert_eq!(store.load_auto_counters(&key), AutoLevelCounters::default());
        // Clearing a key that was never written is harmless.
        let mut never = settings;
        never.curriculum.level += 7;
        store.clear_auto_counters(&[CountersKey::of(&never)]);

        assert_eq!(store.load_sending(), None);
        assert!(store.save_sending("a record"));
        assert_eq!(store.load_sending().as_deref(), Some("a record"));

        // Every write took its name whole, and left nothing behind.
        assert_eq!(
            files(&dir),
            [
                "auto_adjust.json",
                "history",
                "sending.json",
                "settings.json",
                "theme.txt",
                "tutorial_done.txt"
            ]
        );
    }

    /// Every setting written to the file comes back from it, by a store
    /// opened afresh on the same folder, as the next launch opens it.
    #[test]
    fn every_setting_comes_back_on_the_next_launch() {
        let (dir, store) = store("every-setting");
        let moved = every_setting_moved();
        store.save_settings(&moved);
        assert_eq!(DesktopStore::at(dir.0.clone()).load_settings(), moved);
    }

    /// A settings file with the AGC threshold in it comes back with the RF
    /// gain backed off as far, and stays so once it is written again.
    #[test]
    fn a_settings_file_with_an_agc_threshold_is_upgraded_once() {
        let (dir, store) = store("agc-threshold");
        fs::create_dir_all(&dir.0).unwrap();
        let old = r#"{"agcThresholdDb":6,"rfGainDb":-4,"numGroups":7}"#;
        fs::write(dir.0.join(SETTINGS), old).unwrap();
        let read = store.read_settings().expect("settings");
        assert_eq!(read.band.rf_gain_db, -10.0);
        assert_eq!(read.curriculum.num_groups, 7);
        store.save_settings(&read);
        assert_eq!(store.read_settings(), Some(read));
    }

    /// A settings file that does not read at all, edited by hand and left
    /// with a stray comma, is set aside before anything is written over it,
    /// and the app is told where, once. It used to read as no settings at
    /// all, and the first change made went over it.
    #[test]
    fn a_settings_file_that_does_not_read_is_set_aside_before_a_write() {
        let (dir, store) = store("settings-unreadable");
        fs::create_dir_all(&dir.0).unwrap();
        let edited = "{\n  \"level\": 12,\n}";
        fs::write(dir.0.join(SETTINGS), edited).unwrap();
        assert_eq!(store.read_settings(), None);
        let told = store.take_set_aside();
        let [SetAside::Settings { kept: Some(kept) }] = told.as_slice() else {
            panic!("{told:?}");
        };
        assert!(kept.contains("settings.unreadable-"), "{kept}");
        assert_eq!(fs::read_to_string(kept).unwrap(), edited);
        assert_eq!(store.read_settings(), None, "a first launch now");
        assert!(store.take_set_aside().is_empty(), "told of once");
        store.save_settings(&every_setting_moved());
        assert_eq!(store.load_settings(), every_setting_moved());
        assert_eq!(fs::read_to_string(kept).unwrap(), edited, "kept as it was");
    }

    /// Settings that cannot be read at all are never written over.
    #[test]
    fn settings_that_cannot_be_read_are_never_written_over() {
        let (dir, store) = store("settings-held");
        fs::create_dir_all(dir.0.join(SETTINGS)).unwrap();
        assert_eq!(store.read_settings(), None);
        assert!(store.write_settings(&every_setting_moved()).is_err());
        assert!(dir.0.join(SETTINGS).is_dir());
    }

    /// Settings that cannot be written say why, and leave what is there.
    #[test]
    fn settings_that_cannot_be_written_say_so() {
        let (dir, store) = store("settings-unwritable");
        fs::create_dir_all(dir.0.join(SETTINGS)).unwrap();
        assert!(store.write_settings(&every_setting_moved()).is_err());
        assert!(dir.0.join(SETTINGS).is_dir());
        assert_eq!(files(&dir), [SETTINGS], "no scratch file left behind");
    }

    /// The history is what grows: each session is written compact, about
    /// half the size it would be pretty-printed.
    #[test]
    fn the_history_is_written_compact() {
        let (dir, store) = store("compact");
        store_sessions(&store, &[session("2026-09-01")]);
        let records = dir.0.join("history").join("sessions");
        let [name] = names(&records).try_into().expect("one record");
        let raw = fs::read_to_string(records.join(name)).unwrap();
        assert!(!raw.contains('\n'), "{raw}");
    }

    /// No session is ever let go: two thousand stored, two thousand read,
    /// by a store opened afresh as the next launch opens it, oldest first.
    /// The history used to keep only the newest five hundred.
    #[test]
    fn no_session_is_ever_let_go() {
        let (dir, store) = store("no-cap");
        let all: Vec<SessionResult> = (1..=2_000u64)
            .map(|n| SessionResult {
                timestamp: n * 1_000,
                ..session(&format!("day {n}"))
            })
            .collect();
        assert_eq!(
            store_sessions(&store, &all),
            HistorySaved::Stored { kept: 2_000 }
        );
        let read = stored(&DesktopStore::at(dir.0.clone()));
        assert_eq!(read.len(), 2_000);
        assert_eq!(read.first().map(|s| s.timestamp), Some(1_000));
        assert_eq!(read.last().map(|s| s.timestamp), Some(2_000_000));
    }

    #[test]
    fn a_damaged_file_does_not_take_the_rest_with_it() {
        let (dir, store) = store("damaged");
        store.save_theme("light");
        fs::write(dir.0.join(SESSIONS), "{ not json").unwrap();
        fs::write(dir.0.join(SETTINGS), "{ not json").unwrap();
        fs::write(dir.0.join(COUNTERS), "{ not json").unwrap();
        assert!(stored(&store).is_empty());
        assert_eq!(store.load_settings(), TrainingSettings::default().clamp());
        assert_eq!(
            store.load_auto_counters(&CountersKey::of(&TrainingSettings::default())),
            AutoLevelCounters::default()
        );
        assert_eq!(store.load_theme(), "light");
    }

    /// Counters for each of `levels`, the settings they count, and what
    /// they hold.
    fn counted_at(levels: impl IntoIterator<Item = u32>) -> Vec<(CountersKey, AutoLevelCounters)> {
        levels
            .into_iter()
            .map(|level| {
                let mut settings = TrainingSettings::default();
                settings.curriculum.level = level;
                let counters = AutoLevelCounters {
                    above: level,
                    below: 1,
                };
                (CountersKey::of(&settings), counters)
            })
            .collect()
    }

    /// The counters set aside, by what each file holds.
    fn counters_set_aside(dir: &TempDir) -> Vec<String> {
        files(dir)
            .into_iter()
            .filter(|name| name.starts_with("auto_adjust.unreadable-"))
            .map(|name| fs::read_to_string(dir.0.join(name)).unwrap())
            .collect()
    }

    /// A counters file that cannot be read is set aside before the next
    /// count is written, not written over by a file holding that count
    /// alone; one unreadable entry costs that one alone, and stays in the
    /// file as it was, with nothing to set aside.
    #[test]
    fn unreadable_counters_are_set_aside_rather_than_written_over() {
        let (dir, store) = store("counters-unreadable");
        fs::create_dir_all(&dir.0).unwrap();
        fs::write(dir.0.join(COUNTERS), "{ not json").unwrap();
        let counted = counted_at([3, 4, 5]);
        store.save_auto_counters(&counted[0].0, counted[0].1);
        assert_eq!(store.load_auto_counters(&counted[0].0), counted[0].1);
        assert_eq!(counters_set_aside(&dir), ["{ not json"]);

        let damaged = format!(
            r#"{{"{}":{{"above":4,"below":1}},"{}":"nonsense"}}"#,
            counted[1].0.as_str(),
            counted[0].0.as_str()
        );
        fs::write(dir.0.join(COUNTERS), &damaged).unwrap();
        store.save_auto_counters(&counted[2].0, counted[2].1);
        assert_eq!(store.load_auto_counters(&counted[1].0), counted[1].1);
        assert_eq!(store.load_auto_counters(&counted[2].0), counted[2].1);
        assert_eq!(
            store.load_auto_counters(&counted[0].0),
            AutoLevelCounters::default()
        );
        let held: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.0.join(COUNTERS)).unwrap()).unwrap();
        assert_eq!(held[counted[0].0.as_str()], "nonsense", "as it was");
        assert_eq!(counters_set_aside(&dir), ["{ not json"]);
    }

    /// Counters a later build wrote in a shape of its own, which this build
    /// cannot read, stay in the file as they were while this build counts
    /// and clears others, and go only when they are cleared themselves.
    /// Each write kept only the counters this build could read, and the
    /// later build's were gone from the file it reads.
    #[test]
    fn counters_this_build_cannot_read_stay_through_a_write() {
        let (dir, store) = store("counters-later-shape");
        fs::create_dir_all(&dir.0).unwrap();
        let counted = counted_at([3, 4, 5]);
        let later = serde_json::json!({ "runs": [[1, 0], [0, 1]], "v": 2 });
        let held = serde_json::json!({ counted[0].0.as_str(): later });
        fs::write(dir.0.join(COUNTERS), serde_json::to_vec(&held).unwrap()).unwrap();
        let stored = || -> serde_json::Value {
            serde_json::from_slice(&fs::read(dir.0.join(COUNTERS)).unwrap()).unwrap()
        };
        store.save_auto_counters(&counted[1].0, counted[1].1);
        store.clear_auto_counters(std::slice::from_ref(&counted[2].0));
        assert_eq!(stored()[counted[0].0.as_str()], later, "as it was written");
        assert_eq!(store.load_auto_counters(&counted[1].0), counted[1].1);
        assert_eq!(
            store.load_auto_counters(&counted[0].0),
            AutoLevelCounters::default(),
            "not read here"
        );
        assert!(
            counters_set_aside(&dir).is_empty(),
            "nothing lost to set aside"
        );
        store.clear_auto_counters(std::slice::from_ref(&counted[0].0));
        assert_eq!(
            stored().get(counted[0].0.as_str()),
            None,
            "cleared, it goes"
        );
        assert_eq!(store.load_auto_counters(&counted[1].0), counted[1].1);
    }

    /// Two copies of the app counting at once each keep the other's
    /// counts: every count is read afresh just before it is written.
    #[test]
    fn counters_written_by_another_copy_are_kept() {
        let (dir, first) = store("counters-shared");
        let second = DesktopStore::at(dir.0.clone());
        let counted = counted_at([3, 4]);
        first.save_auto_counters(&counted[0].0, counted[0].1);
        second.save_auto_counters(&counted[1].0, counted[1].1);
        assert_eq!(first.load_auto_counters(&counted[0].0), counted[0].1);
        assert_eq!(first.load_auto_counters(&counted[1].0), counted[1].1);
        second.clear_auto_counters(std::slice::from_ref(&counted[0].0));
        assert_eq!(
            first.load_auto_counters(&counted[0].0),
            AutoLevelCounters::default()
        );
        assert_eq!(first.load_auto_counters(&counted[1].0), counted[1].1);
    }

    /// A run whose file could not be read as a session ended stays as it
    /// is kept, one session short. It read as none, and what was counted
    /// on from none was stored over it, so the run started over.
    #[test]
    fn a_run_that_could_not_be_read_is_not_stored_over() {
        let (dir, store) = store("counters-unread");
        let counted = counted_at([3]);
        let (key, run) = (&counted[0].0, counted[0].1);
        store.save_auto_counters(key, run);
        // Unreadable for one read: a folder stands where the file goes.
        let (file, away) = (dir.0.join(COUNTERS), dir.0.join("counters-away"));
        fs::rename(&file, &away).unwrap();
        fs::create_dir(&file).unwrap();
        let read = store.load_auto_counters(key);
        assert_eq!(read, AutoLevelCounters::default(), "read as none");
        fs::remove_dir(&file).unwrap();
        fs::rename(&away, &file).unwrap();
        let counted_on = AutoLevelCounters { above: 1, below: 0 };
        store.save_auto_counters(key, counted_on);
        assert_eq!(store.load_auto_counters(key), run, "the run as it was kept");
        // Read since, it is counted on and stored as ever.
        store.save_auto_counters(key, counted_on);
        assert_eq!(store.load_auto_counters(key), counted_on);
    }

    /// What a later build added to a counter, or to a stored session,
    /// stays when this build writes the file again. Each was written back
    /// as this build reads it, without whatever else it held.
    #[test]
    fn what_a_later_build_added_stays_through_a_write() {
        let (dir, store) = store("later-keys");
        fs::create_dir_all(&dir.0).unwrap();
        let counted = counted_at([3, 4]);
        let held = format!(
            r#"{{"{}":{{"above":1,"below":0,"laterKey":[1]}}}}"#,
            counted[0].0.as_str()
        );
        fs::write(dir.0.join(COUNTERS), held).unwrap();
        store.save_auto_counters(&counted[0].0, counted[0].1);
        store.save_auto_counters(&counted[1].0, counted[1].1);
        let held: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.0.join(COUNTERS)).unwrap()).unwrap();
        assert_eq!(
            held[counted[0].0.as_str()]["laterKey"],
            serde_json::json!([1])
        );
        assert_eq!(store.load_auto_counters(&counted[0].0), counted[0].1);

        let mut later = serde_json::to_value(session("2026-09-01")).unwrap();
        later["laterKey"] = serde_json::json!("kept");
        let whole = format!("[{later}]");
        fs::write(dir.0.join(SESSIONS), &whole).unwrap();
        let (moved, read) = store.load_history().sessions.remove(0);
        let next = SessionResult {
            timestamp: read.timestamp + 1,
            ..session("2026-09-02")
        };
        let record = Record::of(&next, |json| {
            RecordId::next(next.timestamp, Some(moved), json)
        })
        .expect("a record");
        now(store.change_history(HistoryChange {
            put: vec![record],
            ..HistoryChange::default()
        }));
        let read: [Result<Record, Unopened>; 1] = now(store.read_records(vec![moved]))
            .try_into()
            .expect("one");
        let [Ok(held)] = read else {
            panic!("the record moved");
        };
        let held: serde_json::Value = serde_json::from_str(&held.json).unwrap();
        assert_eq!(held["laterKey"], "kept");
        assert_eq!(stored(&store).len(), 2);
        assert_eq!(fs::read_to_string(dir.0.join(SESSIONS)).unwrap(), whole);
    }

    /// A file an editor saved with a byte order mark first, as some editors
    /// save every file, reads as the same file without one: the settings,
    /// the history an older build keeps whole, and the counters. Each was
    /// taken for a file that does not read and set aside: the settings
    /// went back to their defaults, the history was moved with none of its
    /// sessions, and the counters began again.
    #[test]
    fn a_file_saved_with_a_byte_order_mark_reads_as_one_without() {
        let (dir, store) = store("byte-order-mark");
        fs::create_dir_all(&dir.0).unwrap();
        let marked = |raw: Vec<u8>| [b"\xef\xbb\xbf".to_vec(), raw].concat();
        let mut settings = TrainingSettings::default();
        settings.curriculum.num_groups = 9;
        let settings = settings.clamp();
        let pretty = serde_json::to_vec_pretty(&settings).unwrap();
        fs::write(dir.0.join(SETTINGS), marked(pretty)).unwrap();
        let whole = [
            session("2026-09-01"),
            SessionResult {
                timestamp: 2,
                ..session("2026-09-02")
            },
        ];
        let kept = serde_json::to_vec(&whole).unwrap();
        fs::write(dir.0.join(SESSIONS), marked(kept)).unwrap();
        let counted = counted_at([3]);
        let counters = serde_json::json!({ counted[0].0.as_str(): counted[0].1 });
        let counters = serde_json::to_vec(&counters).unwrap();
        fs::write(dir.0.join(COUNTERS), marked(counters)).unwrap();
        assert_eq!(store.load_settings(), settings);
        let dates: Vec<String> = stored(&store)
            .into_iter()
            .map(|session| session.date)
            .collect();
        assert_eq!(dates, ["2026-09-01", "2026-09-02"]);
        assert_eq!(store.load_auto_counters(&counted[0].0), counted[0].1);
        let more = counted_at([4]);
        store.save_auto_counters(&more[0].0, more[0].1);
        assert_eq!(store.load_auto_counters(&counted[0].0), counted[0].1);
        assert!(store.take_set_aside().is_empty());
        let aside: Vec<String> = files(&dir)
            .into_iter()
            .filter(|name| name.contains(".unreadable-"))
            .collect();
        assert!(aside.is_empty(), "{aside:?}");
    }

    #[test]
    fn a_theme_file_with_stray_whitespace_still_reads() {
        let (dir, store) = store("theme");
        fs::create_dir_all(&dir.0).unwrap();
        fs::write(dir.0.join(THEME), "  dark\n").unwrap();
        assert_eq!(store.load_theme(), "dark");
    }

    /// Without touching the process environment: tests run on many threads,
    /// and changing a variable while another thread — or a C library — reads
    /// the environment is undefined behaviour.
    #[test]
    fn the_data_directory_can_be_pointed_somewhere_else() {
        let dir = TempDir::new("datadir");
        assert_eq!(data_dir_from(Some(dir.0.clone().into_os_string())), dir.0);

        // An empty value is ignored rather than writing to the current folder.
        let fallback = data_dir_from(Some(std::ffi::OsString::new()));
        assert_ne!(fallback, PathBuf::new());
        assert!(fallback.ends_with("dust"));
        assert_eq!(fallback, data_dir_from(None));
        assert_eq!(DesktopStore::new().root, data_dir());
    }

    /// A history file that cannot be read at all is set aside, not
    /// overwritten, and told of once. It used to come back as an empty
    /// history, and the next finished session was saved over it — every
    /// session before it gone. Sessions are stored beside it all the same.
    #[test]
    fn an_unreadable_history_is_kept_rather_than_written_over() {
        let (dir, store) = store("unreadable");
        fs::create_dir_all(&dir.0).unwrap();
        let damaged = "{\"this\": \"is not a history\"";
        fs::write(dir.0.join(SESSIONS), damaged).unwrap();

        let read = store.load_history();
        assert!(read.sessions.is_empty());
        let [SetAside::History { kept: Some(told) }] = read.set_aside.as_slice() else {
            panic!("{:?}", read.set_aside);
        };
        assert_eq!(fs::read_to_string(told).unwrap(), damaged);
        assert_eq!(
            store_sessions(&store, &[session("2026-09-02")]),
            HistorySaved::Stored { kept: 1 }
        );
        let again = store.load_history();
        assert_eq!(again.sessions.len(), 1);
        assert!(again.set_aside.is_empty(), "told of once");
        assert_eq!(set_aside(&dir), [damaged]);
    }

    /// A history file that cannot be read for now, nor moved out of the
    /// way, is left alone, and says so: sessions are stored beside it, as
    /// records, and nothing goes over it.
    #[test]
    fn an_unreadable_history_that_cannot_be_moved_is_never_written_over() {
        let (dir, store) = store("stuck");
        fs::create_dir_all(dir.0.join(SESSIONS)).unwrap();
        // A directory where the history belongs: it does not read, and a
        // rename onto it cannot happen.
        let read = store.load_history();
        assert!(read.sessions.is_empty() && !read.complete);
        assert_eq!(
            store_sessions(&store, &[session("2026-09-02")]),
            HistorySaved::Stored { kept: 1 }
        );
        assert_eq!(stored(&store).len(), 1);
        assert!(
            dir.0.join(SESSIONS).is_dir(),
            "the history was written over"
        );
    }

    /// A session that cannot be written says why, leaves what is stored as
    /// it was, and no scratch file behind.
    #[test]
    fn a_session_that_cannot_be_written_leaves_the_rest_alone() {
        let (dir, store) = store("unwritable");
        store_sessions(&store, &[session("2026-09-01")]);
        let records = dir.0.join("history").join("sessions");
        let held = fs::read_dir(&records).unwrap().count();
        // Where the records go cannot take a file.
        let blocked = TempDir::new("unwritable-elsewhere");
        fs::create_dir_all(&blocked.0).unwrap();
        fs::rename(&records, blocked.0.join("sessions")).unwrap();
        fs::write(&records, "not a folder").unwrap();
        let later = SessionResult {
            timestamp: 9_000,
            ..session("2026-09-02")
        };
        assert!(matches!(
            store_sessions(&store, &[later]),
            HistorySaved::Failed(_)
        ));
        assert_eq!(fs::read_to_string(&records).unwrap(), "not a folder");
        fs::remove_file(&records).unwrap();
        fs::rename(blocked.0.join("sessions"), &records).unwrap();
        assert_eq!(fs::read_dir(&records).unwrap().count(), held);
        assert_eq!(stored(&store).len(), 1);
        let left = names(&dir.0.join("history"));
        assert!(left.iter().all(|name| !name.ends_with(".tmp")), "{left:?}");
    }

    /// What every file set aside from the history holds, oldest name first.
    fn set_aside(dir: &TempDir) -> Vec<String> {
        files(dir)
            .into_iter()
            .filter(|name| name.starts_with("sessions.unreadable-"))
            .map(|name| fs::read_to_string(dir.0.join(name)).unwrap())
            .collect()
    }

    /// A clock set behind the history moves nothing stored. Every session
    /// finished since reads as stamped ahead of it, and each keeps the
    /// stamp and the day it was stored with, however often it is read: a
    /// record is never written again. They used to be settled onto the day
    /// of the latest session the clock agreed with as they were read, and
    /// the next save wrote that over them for good.
    #[test]
    fn a_clock_set_behind_moves_no_stored_session() {
        let (dir, store) = store("behind");
        let now_ms = crate::time::now_ms();
        let at = |days_on: i64, date: &str| SessionResult {
            timestamp: now_ms.saturating_add_signed(days_on * 86_400_000),
            ..session(date)
        };
        // The clock was set a week back: the last week reads as ahead.
        let kept = vec![
            at(-10, "2026-10-20"),
            at(-9, "2026-10-21"),
            at(-8, "2026-10-22"),
            at(1, "2026-10-31"),
            at(3, "2026-11-02"),
        ];
        let stamped = |sessions: &[SessionResult]| -> Vec<(u64, String)> {
            sessions
                .iter()
                .map(|session| (session.timestamp, session.date.clone()))
                .collect()
        };
        assert_eq!(
            store_sessions(&store, &kept),
            HistorySaved::Stored { kept: 5 }
        );
        assert_eq!(stamped(&stored(&store)), stamped(&kept));
        // Another session stored, and the history read again as the next
        // launch reads it: the five are as they were.
        let next = SessionResult {
            timestamp: now_ms,
            ..session("2026-10-24")
        };
        let newest = store.load_history().sessions.last().map(|(id, _)| *id);
        let record = Record::of(&next, |json| RecordId::next(next.timestamp, newest, json))
            .expect("a record");
        now(store.change_history(HistoryChange {
            put: vec![record],
            ..HistoryChange::default()
        }));
        let reopened = stored(&DesktopStore::at(dir.0.clone()));
        assert_eq!(stamped(&reopened[..5]), stamped(&kept));
        assert_eq!(reopened.len(), 6, "the new one after them all");
    }

    /// A session deleted is a tombstone beside it, which a store opened
    /// afresh reads as deleted, and a store asked which were deleted names.
    #[test]
    fn the_sessions_deleted_are_remembered() {
        let (dir, store) = store("deleted");
        let kept = [session("2026-09-01")];
        store_sessions(&store, &kept);
        let id = records_for_blob(&kept)[0].id;
        let gone = HistoryChange {
            forget: vec![(id, Deleted::of(&kept[0], 7))],
            ..HistoryChange::default()
        };
        assert_eq!(
            now(store.change_history(gone)),
            HistorySaved::Stored { kept: 0 }
        );
        let another = DesktopStore::at(dir.0.clone());
        assert!(stored(&another).is_empty());
        assert_eq!(now(another.forgotten(vec![id])), [id]);
        let never = RecordId { order: 1, nonce: 1 };
        assert!(now(another.forgotten(vec![never])).is_empty());
    }

    /// A backup goes into the backup folder, never over an earlier one, and
    /// the store remembers when.
    #[test]
    fn a_backup_is_a_new_file_in_the_backup_folder() {
        let (dir, store) = store("backup");
        let folder = TempDir::new("backup-folder");
        let settings = every_setting_moved();
        let backup = || BackupFile::new(&settings, 7, Vec::new());
        assert!(!store.saves_backups(), "a store with no folder saves none");
        assert!(now(store.save_backup("b.json", backup())).is_err());
        let store = store.with_backup_folder(folder.0.clone());
        assert!(store.saves_backups());
        store_sessions(&store, &[session("2026-10-19")]);
        let first = now(store.save_backup("dust-backup-2026-10-19.json", backup()));
        let second = now(store.save_backup("dust-backup-2026-10-19.json", backup()));
        let saved = |name: &str| {
            Ok(format!(
                "Backup saved as {}.",
                folder.0.join(name).display()
            ))
        };
        assert_eq!(first, saved("dust-backup-2026-10-19.json"));
        assert_eq!(second, saved("dust-backup-2026-10-19-2.json"));
        assert_eq!(
            files(&folder),
            [
                "dust-backup-2026-10-19-2.json",
                "dust-backup-2026-10-19.json"
            ],
            "and nothing half written beside them"
        );
        let read =
            read_backup(&fs::read_to_string(folder.0.join("dust-backup-2026-10-19.json")).unwrap())
                .expect("a backup");
        assert_eq!(read.settings, Some(settings.clone()));
        assert_eq!(read.sessions.len(), 1);
        assert_eq!(read.saved_at, 7);

        assert_eq!(store.last_backup(), None);
        store.mark_backup(1_790_000_000_000);
        assert_eq!(store.last_backup(), Some(1_790_000_000_000));
        assert_eq!(files(&dir), ["history", LAST_BACKUP]);
    }

    /// A backup written a session at a time from the records, those the
    /// store has yet to take in their places among them, is byte for byte
    /// the backup written whole of the same history, which every version of
    /// Dust reads; Dust 0.16 reads it as this one does.
    #[test]
    fn a_streamed_backup_reads_back_as_the_whole_one() {
        let (_dir, store) = store("streamed");
        let folder = TempDir::new("streamed-folder");
        let store = store.with_backup_folder(folder.0.clone());
        let settings = every_setting_moved();
        let mut history: Vec<SessionResult> = (1..=5)
            .map(|day| SessionResult {
                timestamp: day * 86_400_000,
                ..session(&format!("2026-10-{day:02}"))
            })
            .collect();
        history[2].contest = Some(cw_core::ContestLog(
            serde_json::json!({ "later": [1, 2.5] }),
        ));
        let records = records_for_blob(&history);
        // The third, and the last, are here and not stored yet.
        now(store.change_history(HistoryChange {
            put: [0, 1, 3].map(|at| records[at].clone()).into(),
            ..HistoryChange::default()
        }));
        assert_eq!(stored(&store).len(), 3);
        let unsaved = vec![records[4].clone(), records[2].clone()];
        let at = 1_790_000_000_000;
        now(store.save_backup("b.json", BackupFile::new(&settings, at, unsaved))).expect("saved");
        let written = fs::read_to_string(folder.0.join("b.json")).unwrap();
        assert_eq!(written, write_backup(&settings, &history, at));
        let read = read_backup(&written).expect("a backup");
        assert_eq!(read_backup_as_0_16_2(&written), Ok(read.clone()));
        assert_eq!(read.sessions.len(), 5);
        assert_eq!(read.settings, Some(settings));
    }

    /// A session stored that this build cannot read, saved by a newer
    /// Dust say, goes into a backup as it is stored, so a build that reads
    /// it restores it whole; one damaged where it lies, that is not even
    /// JSON, cannot, and the user is told. Neither read as the app read
    /// the store, so the app holds neither. A session stored and still to
    /// be heard of as stored is in it once.
    #[test]
    fn a_backup_carries_a_record_this_build_cannot_read_as_it_is() {
        let (dir, store) = store("unread-backed-up");
        let folder = TempDir::new("unread-folder");
        let store = store.with_backup_folder(folder.0.clone());
        let first = SessionResult {
            timestamp: 86_400_000,
            ..session("2026-10-01")
        };
        let records = records_for_blob(std::slice::from_ref(&first));
        now(store.change_history(HistoryChange {
            put: records.clone(),
            ..HistoryChange::default()
        }));
        let sessions = dir.0.join("history").join("sessions");
        let later = r#"{"date":5,"laterShape":{"groups":[1,2]}}"#;
        let (newer, damaged) = (
            RecordId {
                order: 2_000_000_000,
                nonce: 1,
            },
            RecordId {
                order: 3_000_000_000,
                nonce: 1,
            },
        );
        fs::write(sessions.join(format!("{newer}.json")), later).unwrap();
        fs::write(sessions.join(format!("{damaged}.json")), "{ half").unwrap();
        assert_eq!(store.load_history().unread, [newer, damaged]);
        let backup = BackupFile::new(&every_setting_moved(), 9, records)
            .beside_unread([newer, damaged].into());
        let said = now(store.save_backup("b.json", backup)).expect("saved");
        assert!(
            said.ends_with("1 session stored here could not be read, and could not go in it."),
            "{said}"
        );
        let written = fs::read_to_string(folder.0.join("b.json")).unwrap();
        assert!(written.contains(later), "{written}");
        assert!(!written.contains("{ half"), "{written}");
        let read = read_backup(&written).expect("a backup");
        assert_eq!(read.sessions.len(), 1, "once, and what this build reads");
        assert_eq!(read.sessions[0].date, first.date);
        assert_eq!(read.left_out, 1, "and what it does not, counted");
        // As 0.16.2 read it, which counted none it left out.
        let uncounted = crate::persist::backup::Backup {
            left_out: 0,
            ..read
        };
        assert_eq!(read_backup_as_0_16_2(&written), Ok(uncounted));
    }

    /// A history whose folder cannot be listed saves no backup of its own,
    /// nor leaves anything half written, and says it could not read what
    /// it holds; given every session the app holds, it saves those. The
    /// backup used to fail outright, though the app held the whole history
    /// and a backup was the user's only way to keep what it could not
    /// store.
    #[test]
    fn a_history_that_cannot_be_listed_is_backed_up_as_the_app_holds_it() {
        let dir = TempDir::new("unlisted-backed-up");
        let folder = TempDir::new("unlisted-folder");
        let store = DesktopStore::on_worker_at(dir.0.clone()).with_backup_folder(folder.0.clone());
        store.load_history();
        let history: Vec<SessionResult> = (1..=3)
            .map(|day| SessionResult {
                timestamp: day * 86_400_000,
                ..session(&format!("2026-10-{day:02}"))
            })
            .collect();
        let records = records_for_blob(&history);
        wait(store.change_history(HistoryChange {
            put: records[..2].to_vec(),
            ..HistoryChange::default()
        }));
        // The folder of sessions is a file now, which cannot be listed,
        // whoever runs the tests: root too, whom no permission holds.
        let sessions = dir.0.join("history").join("sessions");
        fs::rename(&sessions, dir.0.join("history").join("moved")).unwrap();
        fs::write(&sessions, "").unwrap();
        let settings = every_setting_moved();
        let unsaved = vec![records[2].clone()];
        let said = wait(store.save_backup("b.json", BackupFile::new(&settings, 5, unsaved)));
        assert_eq!(said, Err(NotSaved::Unread));
        assert!(files(&folder).is_empty(), "{:?}", files(&folder));

        let every = BackupFile::new(&settings, 5, records).holding_every_session();
        let said = wait(store.save_backup("b.json", every));
        assert_eq!(
            said,
            Ok(format!(
                "Backup saved as {}.",
                folder.0.join("b.json").display()
            ))
        );
        let written = fs::read_to_string(folder.0.join("b.json")).unwrap();
        assert_eq!(written, write_backup(&settings, &history, 5));
    }

    /// A session stored that cannot be read as the backup is written,
    /// though the app read it, goes in as the app holds it: no backup is
    /// saved until the app gives what it holds. It used to be left out,
    /// and called damaged.
    #[test]
    fn a_session_that_cannot_be_read_goes_in_as_the_app_holds_it() {
        let (dir, store) = store("unreadable-backed-up");
        let folder = TempDir::new("unreadable-folder");
        let store = store.with_backup_folder(folder.0.clone());
        let history: Vec<SessionResult> = (1..=3)
            .map(|day| SessionResult {
                timestamp: day * 86_400_000,
                ..session(&format!("2026-10-{day:02}"))
            })
            .collect();
        let records = records_for_blob(&history);
        store_sessions(&store, &history);
        // Its file is a folder now: listed, and not read, by root too.
        let second = dir
            .0
            .join("history")
            .join("sessions")
            .join(format!("{}.json", records[1].id));
        fs::remove_file(&second).unwrap();
        fs::create_dir(&second).unwrap();
        let settings = every_setting_moved();
        let said = now(store.save_backup("b.json", BackupFile::new(&settings, 5, Vec::new())));
        assert_eq!(said, Err(NotSaved::Unread));
        assert!(files(&folder).is_empty(), "{:?}", files(&folder));

        let every = BackupFile::new(&settings, 5, records).holding_every_session();
        let said = now(store.save_backup("b.json", every)).expect("saved");
        assert!(!said.contains("could not go in it"), "{said}");
        let written = fs::read_to_string(folder.0.join("b.json")).unwrap();
        assert_eq!(written, write_backup(&settings, &history, 5));
    }

    /// A session deleted never goes into a backup: not one whose deletion
    /// was made, nor one whose deletion was cut short and left its record
    /// beside its tombstone, nor one the app still holds as yet to be
    /// stored. Restoring the backup would bring each back. None of them
    /// is told of as left out.
    #[test]
    fn a_session_deleted_never_goes_into_a_backup() {
        let (dir, store) = store("deleted-backed-up");
        let folder = TempDir::new("deleted-folder");
        let store = store.with_backup_folder(folder.0.clone());
        let history: Vec<SessionResult> = (1..=5)
            .map(|day| SessionResult {
                timestamp: day * 86_400_000,
                ..session(&format!("2026-10-{day:02}"))
            })
            .collect();
        let records = records_for_blob(&history);
        store_sessions(&store, &history[..3]);
        let forgotten = HistoryChange {
            forget: vec![(records[1].id, Deleted::of(&history[1], 7))],
            ..HistoryChange::default()
        };
        assert_eq!(
            now(store.change_history(forgotten)),
            HistorySaved::Stored { kept: 0 }
        );
        // The fourth was deleted, and its record never went: a deletion
        // cut short.
        let history_dir = dir.0.join("history");
        let tombstone = |at: usize| {
            fs::write(
                history_dir
                    .join("deleted")
                    .join(format!("{}.json", records[at].id)),
                serde_json::to_vec(&Deleted::of(&history[at], 7)).unwrap(),
            )
            .unwrap();
        };
        fs::write(
            history_dir
                .join("sessions")
                .join(format!("{}.json", records[3].id)),
            &records[3].json,
        )
        .unwrap();
        tombstone(3);
        // The fifth the app holds as yet to be stored, and its deletion was
        // made.
        tombstone(4);
        let settings = every_setting_moved();
        let unsaved = vec![records[4].clone()];
        let said = now(store.save_backup("b.json", BackupFile::new(&settings, 5, unsaved)))
            .expect("saved");
        assert_eq!(
            said,
            format!("Backup saved as {}.", folder.0.join("b.json").display()),
            "nothing left out"
        );
        let written = fs::read_to_string(folder.0.join("b.json")).unwrap();
        let kept = [0, 2].map(|at| history[at].clone());
        assert_eq!(written, write_backup(&settings, &kept, 5));

        // Every session the app holds given, the deleted ones stay out all
        // the same.
        let every = BackupFile::new(&settings, 5, records).holding_every_session();
        now(store.save_backup("c.json", every)).expect("saved");
        let written = fs::read_to_string(folder.0.join("c.json")).unwrap();
        assert_eq!(written, write_backup(&settings, &kept, 5));
    }

    /// The app's store saves a backup on the history's own thread: the
    /// same file, said of in the same words.
    #[test]
    fn a_backup_is_written_on_the_historys_own_thread() {
        let dir = TempDir::new("backup-on-worker");
        let folder = TempDir::new("backup-on-worker-folder");
        let store = DesktopStore::on_worker_at(dir.0.clone()).with_backup_folder(folder.0.clone());
        store.load_history();
        let history = [session("2026-10-01")];
        wait(store.change_history(HistoryChange {
            put: records_for_blob(&history),
            ..HistoryChange::default()
        }));
        let settings = every_setting_moved();
        let said = wait(store.save_backup("b.json", BackupFile::new(&settings, 3, Vec::new())));
        assert_eq!(
            said,
            Ok(format!(
                "Backup saved as {}.",
                folder.0.join("b.json").display()
            ))
        );
        let written = fs::read_to_string(folder.0.join("b.json")).unwrap();
        assert_eq!(written, write_backup(&settings, &history, 3));
    }

    #[test]
    fn reads_the_package_name_from_cmdline() {
        assert_eq!(
            package_from_cmdline(b"dev.dust.morse\0").as_deref(),
            Some("dev.dust.morse")
        );
        assert_eq!(
            package_from_cmdline(b"dev.dust.morse\0/system/bin/app_process\0").as_deref(),
            Some("dev.dust.morse")
        );
        assert_eq!(
            package_from_cmdline(b"dev.dust.morse:remote\0").as_deref(),
            Some("dev.dust.morse")
        );
    }

    #[test]
    fn rejects_anything_that_is_not_a_package() {
        assert_eq!(package_from_cmdline(b""), None);
        assert_eq!(package_from_cmdline(b"\0"), None);
        // A desktop process name has no dots and must not become a /data/data path.
        assert_eq!(package_from_cmdline(b"dust\0"), None);
        assert_eq!(package_from_cmdline(b"/usr/bin/dust\0"), None);
    }

    /// The phone's owner keeps the app's files under `/data/user/0`, which
    /// is `/data/data`; a work profile, another user, Private Space or a
    /// cloned app under a user of its own, read from the process's uid.
    #[test]
    fn the_android_files_folder_is_the_users_own() {
        let status = |uid: &str| {
            format!(
                "Name:\tdev.dust.morse\nUmask:\t0077\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\nGid:\t{uid}\t{uid}\t{uid}\t{uid}\n"
            )
        };
        assert_eq!(android_user_from_status(&status("10123")), Some(0));
        assert_eq!(android_user_from_status(&status("1010123")), Some(10));
        assert_eq!(android_user_from_status(&status("95010123")), Some(950));
        assert_eq!(android_user_from_status("Name:\tdust\n"), None);
        assert_eq!(android_user_from_status("Uid:\tnobody\n"), None);
        assert_eq!(
            android_files_dir_of(0, "dev.dust.morse"),
            PathBuf::from("/data/user/0/dev.dust.morse/files")
        );
        assert_eq!(
            android_files_dir_of(10, "dev.dust.morse"),
            PathBuf::from("/data/user/10/dev.dust.morse/files")
        );
    }

    /// A lock across copies of the app is held by one copy at a time, each
    /// lock apart from the other, and is taken by the next copy to try it
    /// once let go of: each in a file of its own beside what sync keeps,
    /// which it leaves as it is. The lock files stay, for the next copy to
    /// lock.
    #[test]
    fn a_lock_across_copies_is_held_by_one_copy_at_a_time() {
        let (dir, first) = store("locks");
        let second = DesktopStore::at(dir.0.clone());
        let kept = r#"{"key":"secret"}"#;
        first.save_sync(Some(kept)).expect("saved");
        let held = |store: &DesktopStore, lock: Lock, why: &str| match now(store.try_lock(lock)) {
            Locking::Held(held) => held,
            other => panic!("{why}: {other:?}"),
        };
        let run = held(&first, Lock::SyncRun, "held by the first copy to try it");
        let busy = now(second.try_lock(Lock::SyncRun));
        assert!(matches!(busy, Locking::Busy), "held by the other: {busy:?}");
        let state = held(&second, Lock::SyncState, "what sync keeps is a lock apart");
        let busy = now(first.try_lock(Lock::SyncState));
        assert!(matches!(busy, Locking::Busy), "{busy:?}");
        drop(run);
        let run = held(&second, Lock::SyncRun, "free once let go of");
        drop((run, state));
        // Restores, a lock apart, one window's at a time.
        let restores = held(&first, Lock::Restore, "restores are a lock apart");
        let busy = now(second.try_lock(Lock::Restore));
        assert!(matches!(busy, Locking::Busy), "{busy:?}");
        drop(restores);
        let restores = held(&second, Lock::Restore, "free once let go of");
        drop(restores);
        assert_eq!(second.load_sync().as_deref(), Some(kept), "left as it is");
        let names = files(&dir);
        for name in ["sync-run.lock", "sync.lock", "restore.lock", SYNC] {
            assert!(names.iter().any(|held| held == name), "{name}: {names:?}");
        }
        let _ = held(&first, Lock::SyncRun, "locked again where it stayed");
    }

    /// Where the folder of the lock files cannot be made, there is no lock,
    /// and sync goes on without one, as it did before there were locks.
    #[test]
    fn a_lock_whose_file_cannot_be_made_is_none() {
        let dir = TempDir::new("locks-nowhere");
        fs::create_dir_all(&dir.0).unwrap();
        let not_a_folder = dir.0.join("a file");
        fs::write(&not_a_folder, "").unwrap();
        let store = DesktopStore::at(not_a_folder);
        let none = now(store.try_lock(Lock::SyncRun));
        assert!(matches!(none, Locking::Unlockable), "{none:?}");
    }

    /// What sync keeps, the key to the synced copy and the sign-in, is the
    /// user's alone to read, whatever the folder's other files are; and so
    /// is one an earlier build left open to every user, once written again.
    #[cfg(unix)]
    #[test]
    fn what_sync_keeps_is_for_the_user_alone_to_read() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, store) = store("sync-kept");
        let mode = || {
            fs::metadata(dir.0.join(SYNC))
                .expect("kept")
                .permissions()
                .mode()
                & 0o777
        };
        store.save_sync(Some(r#"{"key":"secret"}"#)).expect("saved");
        assert_eq!(mode(), 0o600, "{:o}", mode());
        assert_eq!(store.load_sync().as_deref(), Some(r#"{"key":"secret"}"#));
        fs::set_permissions(dir.0.join(SYNC), fs::Permissions::from_mode(0o644)).unwrap();
        store.save_sync(Some("{}")).expect("saved");
        assert_eq!(mode(), 0o600, "{:o}", mode());
        assert_eq!(store.load_sync().as_deref(), Some("{}"));
        assert!(
            files(&dir).iter().all(|name| !name.ends_with(".tmp")),
            "{:?}",
            files(&dir)
        );
        store.save_sync(None).expect("cleared");
        assert_eq!(store.load_sync(), None);
    }

    /// On Windows, what sync keeps is the user's alone by its access list:
    /// the account the app runs as alone may open it, and it inherits
    /// nothing from its folder; and so is one an earlier build left with
    /// its folder's list, once written again. CI's Windows lint compiles
    /// this, and runs no test: it is run by hand on Windows.
    #[cfg(windows)]
    #[test]
    fn what_sync_keeps_is_for_the_user_alone_to_read_on_windows() {
        use crate::persist::acl::{access_list, the_users_alone};
        let (dir, store) = store("sync-kept");
        let the_users = the_users_alone().expect("the user's list");
        let list = || access_list(&fs::File::open(dir.0.join(SYNC)).expect("kept")).expect("read");
        store.save_sync(Some(r#"{"key":"secret"}"#)).expect("saved");
        assert_eq!(list(), the_users);
        assert_eq!(store.load_sync().as_deref(), Some(r#"{"key":"secret"}"#));
        fs::remove_file(dir.0.join(SYNC)).unwrap();
        fs::write(dir.0.join(SYNC), "{}").unwrap();
        assert_ne!(
            list(),
            the_users,
            "a file made as any other is has its folder's list"
        );
        store.save_sync(Some("{}")).expect("saved");
        assert_eq!(list(), the_users);
        assert_eq!(store.load_sync().as_deref(), Some("{}"));
        assert!(
            files(&dir).iter().all(|name| !name.ends_with(".tmp")),
            "{:?}",
            files(&dir)
        );
        store.save_sync(None).expect("cleared");
        assert_eq!(store.load_sync(), None);
    }

    /// On Windows, what sync keeps goes only into a file made for it: one
    /// already where it is made, another account's say, is never written
    /// into, and no one else may open the one made while it is open, before
    /// its list is set or after. CI's Windows lint compiles this, and runs
    /// no test: it is run by hand on Windows.
    #[cfg(windows)]
    #[test]
    fn what_sync_keeps_goes_into_no_file_already_there_on_windows() {
        let dir = TempDir::new("sync-new");
        fs::create_dir_all(&dir.0).unwrap();
        let theirs = dir.0.join(".sync.json.theirs.tmp");
        fs::write(&theirs, "theirs").unwrap();
        let refused = private_file(&theirs).expect_err("not written into");
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists, "{refused}");
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "theirs");
        let ours = dir.0.join(".sync.json.ours.tmp");
        let open = private_file(&ours).expect("made");
        assert!(
            fs::File::open(&ours).is_err(),
            "no one else opens it while it is open"
        );
        drop(open);
        assert!(fs::File::open(&ours).is_ok(), "the user, once it is shut");
    }

    /// On Android, a history past 20 MB is about to outgrow Android's own
    /// backup of the app, which takes none of an app past 25 MB; nowhere
    /// else is there such a limit. The store knows how large its history
    /// is from the history itself.
    #[test]
    fn a_history_past_twenty_megabytes_outgrows_androids_own_backup() {
        assert!(!outgrows_device_backup(DEVICE_BACKUP_WARN_BYTES, true));
        assert!(outgrows_device_backup(DEVICE_BACKUP_WARN_BYTES + 1, true));
        assert!(!outgrows_device_backup(u64::MAX, false));
        let (_dir, store) = store("outgrown");
        store.load_history();
        let history = [session("2026-10-01"), session("2026-10-02")];
        let records = records_for_blob(&history);
        store_sessions(&store, &history);
        let held: usize = records.iter().map(|record| record.json.len()).sum();
        assert_eq!(store.history.bytes(), held as u64);
        assert!(!store.outgrows_device_backup(), "not on this platform");
    }

    /// With no data folder to be had — no home to find one from — the
    /// store still goes somewhere whole, never under whatever folder the
    /// app was started in.
    #[test]
    fn the_data_directory_is_never_a_relative_path() {
        assert!(under_data_dir(None).is_absolute());
        assert!(under_data_dir(None).ends_with("dust"));
        let data = std::env::temp_dir().join("data");
        assert_eq!(under_data_dir(Some(data.clone())), data.join("dust"));
        assert!(data_dir_from(None).is_absolute());
    }
}
