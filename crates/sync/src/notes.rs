//! The PC's vault: reads it again and again, tells ToDo-Hub what is in it, and carries out the
//! ticks and notes that were asked for. The only part of ToDo-Hub that touches a vault.
//! See docs/vault.md.
//!
//! What comes over sync never says where to write. A request names a task by its ID, and the
//! note, heading and line are those this computer's own scan found under that ID.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use jiff::civil::Date;
use todo_hub_server::{DATABASE, Notes, NotesStatus};
use todo_hub_store::{Answer, Asked, LineState, Request, Seen, Store, VaultInfo, vault_task_id};
use todo_hub_vault::{
    DEFAULT_EXCLUDE, Edit, Outcome, Scan, Scanner, Scope, Task, clean, fingerprint,
    fingerprint_note, has_note_line, prune_backups, write,
};
use uuid::Uuid;

/// How often the vault is looked at.
const EVERY: Duration = Duration::from_secs(3);
/// How often the database is looked at for a new request.
const LOOK: Duration = Duration::from_millis(500);
/// A note is written only after it has been left alone this long.
const QUIET: Duration = Duration::from_secs(2);
const BACKUPS: &str = "vault-backups";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

// Settings of this computer only; the settings table is never synced.
const FOLDER: &str = "vault_folder";
const INCLUDE: &str = "vault_include";
const EXCLUDE: &str = "vault_exclude";
const WRITING: &str = "vault_writing";
const ID: &str = "vault_id";
const CLAIM: &str = "vault_claim";
const SALT: &str = "vault_salt";

/// Shows the person a folder dialog. `None`: nothing was chosen.
pub type Picker = Box<dyn Fn() -> Option<PathBuf> + Send + Sync>;

#[derive(Default)]
struct State {
    scanner: Scanner,
    /// Requests whose note was busy: when to try again, and how often it has been.
    busy: HashMap<String, (Instant, u32)>,
    /// Tasks the last look did not find. Gone only if the next does not find them either.
    missed: HashSet<String>,
    pruned: Option<Instant>,
}

pub struct Keeper {
    store: Mutex<Store>,
    data: PathBuf,
    picker: Picker,
    state: Mutex<State>,
    status: Mutex<NotesStatus>,
    quiet: Duration,
    stopping: Mutex<bool>,
    wake: Condvar,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn words(error: impl std::fmt::Display) -> String {
    tracing::warn!(%error, "the vault");
    "Something went wrong on this computer. The log says what.".to_owned()
}

fn today() -> Date {
    jiff::Zoned::now().date()
}

/// Everything one look needs.
struct Settings {
    folder: Option<PathBuf>,
    include: String,
    exclude: String,
    writing: bool,
    id: String,
    claim: bool,
    salt: String,
}

/// What stands around an equal line, as a fingerprint keyed with a secret of this PC, so that a
/// server learns nothing from it. Empty for a line that is the only one.
fn near(task: &Task, salt: &str) -> String {
    if task.count < 2 {
        return String::new();
    }
    let around = format!("{salt}\0{}\0{}", task.near.0, task.near.1);
    format!("{:016x}", fingerprint(around.as_bytes()))
}

/// Each found line, numbered within its note.
fn seen(tasks: &[Task], salt: &str) -> Vec<Seen> {
    let mut next: HashMap<&str, u32> = HashMap::new();
    tasks
        .iter()
        .map(|task| {
            let ord = next.entry(&task.note).or_default();
            *ord += 1;
            Seen {
                note: task.note.clone(),
                heading: task.heading.clone(),
                text: task.text.clone(),
                position: task.position,
                equal: task.count,
                ord: *ord,
                open: task.open,
                near: near(task, salt),
            }
        })
        .collect()
}

fn index(scan: &Scan) -> HashMap<String, Task> {
    scan.tasks
        .iter()
        .map(|t| {
            let id = vault_task_id(&t.note, &t.heading, &t.text, t.position);
            (id, t.clone())
        })
        .collect()
}

impl Keeper {
    pub fn open(data_dir: &Path, picker: Picker) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir).map_err(|error| error.to_string())?;
        let store = Store::open(&data_dir.join(DATABASE)).map_err(|error| error.to_string())?;
        let keeper = Self {
            store: Mutex::new(store),
            data: data_dir.to_owned(),
            picker,
            state: Mutex::default(),
            status: Mutex::default(),
            quiet: QUIET,
            stopping: Mutex::new(false),
            wake: Condvar::new(),
        };
        let settings = keeper.settings()?;
        keeper.show(&settings);
        Ok(keeper)
    }

    /// For tests, which cannot wait.
    pub fn quiet(mut self, quiet: Duration) -> Self {
        self.quiet = quiet;
        self
    }

    fn settings(&self) -> Result<Settings, String> {
        let store = lock(&self.store);
        let get = |name: &str| -> Result<String, String> {
            Ok(store.setting(name).map_err(words)?.unwrap_or_default())
        };
        let mut id = get(ID)?;
        if id.is_empty() {
            id = Uuid::now_v7().to_string();
            store.set_setting(ID, &id).map_err(words)?;
        }
        let mut salt = get(SALT)?;
        if salt.is_empty() {
            salt = Uuid::new_v4().to_string();
            store.set_setting(SALT, &salt).map_err(words)?;
        }
        let folder = get(FOLDER)?;
        Ok(Settings {
            folder: (!folder.is_empty()).then(|| PathBuf::from(folder)),
            include: get(INCLUDE)?,
            exclude: store
                .setting(EXCLUDE)
                .map_err(words)?
                .unwrap_or_else(|| DEFAULT_EXCLUDE.join("\n")),
            writing: get(WRITING)? == "1",
            id,
            claim: get(CLAIM)? == "1",
            salt,
        })
    }

    fn show(&self, settings: &Settings) {
        let mut status = lock(&self.status);
        status.folder = settings
            .folder
            .as_ref()
            .map(|folder| folder.display().to_string());
        status.include.clone_from(&settings.include);
        status.exclude.clone_from(&settings.exclude);
        status.writing = settings.writing;
    }

    /// A person chose this folder. The app never looks for one itself.
    pub fn set_folder(&self, folder: &Path) -> Result<(), String> {
        if !folder.is_absolute() || !folder.is_dir() {
            return Err("That is not a folder on this computer.".to_owned());
        }
        let folder = folder
            .to_str()
            .ok_or("That folder's name cannot be read.")?;
        {
            let mut state = lock(&self.state);
            state.scanner = Scanner::default();
            state.missed.clear();
            let store = lock(&self.store);
            store.set_setting(FOLDER, folder).map_err(words)?;
            store.set_setting(CLAIM, "1").map_err(words)?;
            // A new folder starts with writing off.
            store.set_setting(WRITING, "").map_err(words)?;
        }
        let settings = self.settings()?;
        self.show(&settings);
        Ok(())
    }

    /// One look: read the vault, record what changed, carry out what was asked.
    pub fn pass(&self) {
        let mut state = lock(&self.state);
        if state.pruned.is_none_or(|at| at.elapsed() > DAY) {
            prune_backups(&self.data.join(BACKUPS));
            state.pruned = Some(Instant::now());
        }
        match self.look(&mut state) {
            Ok(changed) => {
                if changed {
                    lock(&self.status).revision += 1;
                }
            }
            Err(problem) => lock(&self.status).problem = Some(problem),
        }
    }

    fn look(&self, state: &mut State) -> Result<bool, String> {
        let settings = self.settings()?;
        self.show(&settings);
        let Some(root) = &settings.folder else {
            return self.withdraw(&settings.id);
        };
        let scope = Scope::new(&settings.include, &settings.exclude);
        let scan = state.scanner.scan(root, &scope).map_err(|error| {
            tracing::warn!(%error, "the vault folder");
            "The vault folder cannot be read. Nothing is changed until it can.".to_owned()
        })?;
        let index = index(&scan);
        let unread: Vec<(String, String)> = scan
            .unread
            .iter()
            .map(|u| (u.path.clone(), u.why.words().to_owned()))
            .collect();

        let (mut changed, requests) = {
            let store = lock(&self.store);
            let missing: HashSet<String> = store
                .vault_rows(&settings.id)
                .map_err(words)?
                .into_iter()
                .filter(|row| row.state != LineState::Gone && !index.contains_key(&row.id))
                .filter(|row| !scan.unread.iter().any(|u| u.covers(&row.note)))
                .map(|row| row.id)
                .collect();
            let gone: Vec<String> = missing.intersection(&state.missed).cloned().collect();
            state.missed = missing;
            let mut changed = store
                .save_scan(
                    &settings.id,
                    settings.claim,
                    &seen(&scan.tasks, &settings.salt),
                    &gone,
                )
                .map_err(words)?;
            if settings.claim {
                store.set_setting(CLAIM, "").map_err(words)?;
            }
            let info = VaultInfo {
                writing: settings.writing,
                unread: unread.len(),
            };
            changed |= store.set_vault_info(&settings.id, &info).map_err(words)?;
            (changed, self.waiting(&store, &settings.id)?)
        };

        let mut wrote = false;
        for (request, note) in requests {
            let task = index.get(&request.ask.task);
            if task.is_none() && scan.unread.iter().any(|u| u.covers(&note)) {
                continue;
            }
            let tried = state.busy.get(&request.id).copied();
            if tried.is_some_and(|(next, _)| Instant::now() < next) {
                continue;
            }
            let answer = self.carry_out(&settings, root, &scope, &request, task)?;
            match answer {
                Some(_) => {
                    state.busy.remove(&request.id);
                }
                // Try again, less and less often: at most once a minute.
                None => {
                    let times = tried.map_or(0, |(_, times)| times);
                    let wait = if self.quiet.is_zero() {
                        Duration::ZERO
                    } else {
                        Duration::from_secs(1 << times.min(6)).min(Duration::from_secs(60))
                    };
                    state
                        .busy
                        .insert(request.id.clone(), (Instant::now() + wait, times + 1));
                }
            }
            if let Some(answer) = answer {
                lock(&self.store)
                    .answer_vault(&request.id, answer)
                    .map_err(words)?;
                wrote |= answer == Answer::Done;
                changed = true;
            }
        }
        if wrote {
            let after = state.scanner.scan(root, &scope).map_err(words)?;
            lock(&self.store)
                .save_scan(
                    &settings.id,
                    false,
                    &seen(&after.tasks, &settings.salt),
                    &[],
                )
                .map_err(words)?;
        }

        let mut status = lock(&self.status);
        status.notes = scan.notes;
        status.unread = unread;
        status.problem = None;
        Ok(changed)
    }

    /// The requests for this PC's tasks that have no answer yet, each with its task's note.
    fn waiting(&self, store: &Store, vault: &str) -> Result<Vec<(Request, String)>, String> {
        let mut waiting = Vec::new();
        for request in store.vault_requests().map_err(words)? {
            if request.answer.is_some() {
                continue;
            }
            if let Some(task) = store.vault_task(&request.ask.task).map_err(words)?
                && task.vault == vault
            {
                waiting.push((request, task.note));
            }
        }
        Ok(waiting)
    }

    /// The answer for one request, or `None` to try again later.
    fn carry_out(
        &self,
        settings: &Settings,
        root: &Path,
        scope: &Scope,
        request: &Request,
        task: Option<&Task>,
    ) -> Result<Option<Answer>, String> {
        let journal = lock(&self.store)
            .vault_journal(&request.id)
            .map_err(words)?;
        // Done before; the server may have forgotten.
        if let Some((Some(answer), _, _)) = journal {
            return Ok(Some(answer));
        }
        if !settings.writing {
            return Ok(Some(Answer::Off));
        }
        let Some(task) = task else {
            return Ok(Some(Answer::Changed));
        };
        // The program stopped between writing and noting the answer.
        if let Some((None, before, after)) = journal {
            let now = fingerprint_note(root, scope, &task.note);
            if now == Some(after) {
                return Ok(Some(Answer::Done));
            }
            // A tick can safely be tried again. A note whose line is there was written; one
            // whose note was changed since is not tried again, or it might be there twice.
            if now != Some(before) && request.ask.kind == Asked::Note {
                let date = request.ask.date.parse().unwrap_or_else(|_| today());
                let Edit::Note(line) = Edit::note(&date.to_string(), &request.ask.words) else {
                    unreachable!("a note");
                };
                let written = has_note_line(root, scope, &task.target(), &line);
                return Ok(Some(if written {
                    Answer::Done
                } else {
                    Answer::Changed
                }));
            }
        }
        let edit = match request.ask.kind {
            Asked::Tick => Edit::Tick,
            Asked::Note => {
                if clean(&request.ask.words).is_empty() {
                    return Ok(Some(Answer::Failed));
                }
                let date: Date = request.ask.date.parse().unwrap_or_else(|_| today());
                Edit::note(&date.to_string(), &request.ask.words)
            }
        };
        let mut target = task.target();
        if near(task, &settings.salt) != request.ask.near {
            return Ok(Some(Answer::Changed));
        }
        // As many equal lines as when the person looked, or it is not the same line for sure.
        target.count = request.ask.equal;
        let outcome = write(
            root,
            scope,
            &target,
            &edit,
            &self.data.join(BACKUPS),
            self.quiet,
            |before, after| {
                lock(&self.store)
                    .journal_vault(&request.id, before, after)
                    .is_ok()
            },
        );
        Ok(match outcome {
            Outcome::Done => Some(Answer::Done),
            Outcome::Changed => Some(Answer::Changed),
            Outcome::Refused(why) => {
                tracing::warn!(why = why.words(), "a note was not written");
                Some(Answer::Failed)
            }
            Outcome::Busy => {
                lock(&self.store)
                    .forget_vault_journal(&request.id)
                    .map_err(words)?;
                None
            }
        })
    }

    /// No folder is chosen: this PC's tasks leave the screens.
    fn withdraw(&self, vault: &str) -> Result<bool, String> {
        let store = lock(&self.store);
        let rows = store.vault_rows(vault).map_err(words)?;
        for (request, _) in self.waiting(&store, vault)? {
            store
                .answer_vault(&request.id, Answer::Off)
                .map_err(words)?;
        }
        let ids: Vec<String> = rows.into_iter().map(|row| row.id).collect();
        let mut changed = store.save_scan(vault, false, &[], &ids).map_err(words)?;
        if store.has_vault_info(vault).map_err(words)? {
            let none = VaultInfo::default();
            changed |= store.set_vault_info(vault, &none).map_err(words)?;
        }
        let mut status = lock(&self.status);
        status.notes = 0;
        status.unread.clear();
        status.problem = None;
        Ok(changed)
    }

    fn stopped_after(&self, wait: Duration) -> bool {
        let stopping = lock(&self.stopping);
        let (stopping, _) = self
            .wake
            .wait_timeout_while(stopping, wait, |stopping| !*stopping)
            .unwrap_or_else(PoisonError::into_inner);
        *stopping
    }

    /// Looks on a thread of its own: at once after a request, and every few seconds.
    pub fn run(self: Arc<Self>) -> Keeping {
        let keeper = self.clone();
        let thread = std::thread::spawn(move || {
            let mut last: Option<Instant> = None;
            loop {
                let asked = keeper.settings().is_ok_and(|settings| {
                    let store = lock(&keeper.store);
                    keeper
                        .waiting(&store, &settings.id)
                        .is_ok_and(|w| !w.is_empty())
                });
                if last.is_none_or(|at| at.elapsed() >= if asked { LOOK * 2 } else { EVERY }) {
                    keeper.pass();
                    last = Some(Instant::now());
                }
                if keeper.stopped_after(LOOK) {
                    return;
                }
            }
        });
        Keeping {
            keeper: self,
            thread,
        }
    }
}

/// The background thread of [`Keeper::run`].
pub struct Keeping {
    keeper: Arc<Keeper>,
    thread: JoinHandle<()>,
}

impl Keeping {
    pub fn stop(self) {
        *lock(&self.keeper.stopping) = true;
        self.keeper.wake.notify_all();
        let _ = self.thread.join();
    }
}

impl Notes for Keeper {
    fn status(&self) -> NotesStatus {
        lock(&self.status).clone()
    }

    fn choose_folder(&self) -> Result<(), String> {
        match (self.picker)() {
            Some(folder) => self.set_folder(&folder),
            None => Ok(()),
        }
    }

    fn save(&self, include: &str, exclude: &str, writing: bool) -> Result<(), String> {
        {
            let _state = lock(&self.state);
            let store = lock(&self.store);
            store.set_setting(INCLUDE, include).map_err(words)?;
            store.set_setting(EXCLUDE, exclude).map_err(words)?;
            store
                .set_setting(WRITING, if writing { "1" } else { "" })
                .map_err(words)?;
        }
        let settings = self.settings()?;
        self.show(&settings);
        Ok(())
    }

    fn forget(&self) -> Result<(), String> {
        {
            let mut state = lock(&self.state);
            state.scanner = Scanner::default();
            state.missed.clear();
            let store = lock(&self.store);
            store.set_setting(FOLDER, "").map_err(words)?;
            store.set_setting(WRITING, "").map_err(words)?;
        }
        let settings = self.settings()?;
        self.show(&settings);
        Ok(())
    }
}
