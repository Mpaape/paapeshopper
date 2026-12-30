//! Who is there, who is free and which work waits. All in memory: a search
//! does not outlive the process, and the devices come back by themselves.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

use shopper_domain::device_terms::{Stop, StoreConsent};
use shopper_domain::devices::{
    AppState, DeviceRecord, LastSearch, Need, Report, Stage, Task, Turn, Work,
};
use shopper_domain::normalize::matching_key;
use shopper_domain::search::ListingCard;
use shopper_domain::{DeviceId, ErrorCode, JobId, ListingId, PersonId, SourceError, SourceId};
use time::OffsetDateTime;
use tokio::sync::{watch, Notify};

use super::{ulid, DeviceView, PairingCode};
use crate::error::EngineError;

/// A device that said nothing for longer than this is off.
const ONLINE_SECONDS: i64 = 75;
/// Work whose device went silent goes to another after this.
const LEASE_SECONDS: i64 = 40;
const TRIES: u8 = 3;
/// The same search is answered from memory for this long.
const MEMORY_SECONDS: i64 = 600;
const WRONG_CODES_PER_MINUTE: usize = 20;
/// How often "seen now" is worth a write.
const SAVE_SEEN_SECONDS: i64 = 60;

fn since(now: OffsetDateTime, at: OffsetDateTime) -> i64 {
    (now - at).whole_seconds()
}

/// What a search sees of the work of a device, as it goes.
#[derive(Debug, Clone, Default)]
pub(crate) struct JobView {
    pub(crate) cards: Vec<ListingCard>,
    pub(crate) stage: Stage,
    pub(crate) error: Option<SourceError>,
}

/// Whether a device of a person can search in an application now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Standing {
    Ready,
    Needs(Need),
    /// Its name: off, or without a connection.
    Away(String),
}

/// The work a report belongs to.
pub(crate) struct Held {
    pub(super) person: PersonId,
    pub(super) app: SourceId,
    pub(super) device_name: String,
}

/// What came of a report, with what is worth writing.
#[derive(Default)]
pub(super) struct Advance {
    pub(super) go_on: bool,
    pub(super) device: Option<DeviceRecord>,
    pub(super) consent: Option<StoreConsent>,
}

struct Device {
    record: DeviceRecord,
    saved_seen: Option<OffsetDateTime>,
    need: Option<Need>,
}

impl Device {
    fn online(&self, now: OffsetDateTime) -> bool {
        self.record
            .last_seen_at
            .is_some_and(|at| since(now, at) <= ONLINE_SECONDS)
    }

    fn app(&self, app: &SourceId) -> Option<&AppState> {
        self.record
            .apps
            .iter()
            .find(|state| state.app == *app && state.searchable())
    }
}

struct Job {
    id: JobId,
    person: PersonId,
    app: SourceId,
    task: Task,
    created: OffsetDateTime,
    by: Option<DeviceId>,
    heard: OffsetDateTime,
    tries: u8,
    listed: Option<OffsetDateTime>,
    listings: HashMap<u32, ListingId>,
    view: watch::Sender<JobView>,
}

impl Job {
    fn stage(&self) -> Stage {
        self.view.borrow().stage
    }

    fn failed(&self) -> bool {
        self.view.borrow().error.is_some()
    }

    fn open(&self) -> bool {
        self.stage() != Stage::Done && !self.failed()
    }

    fn is_search(&self) -> bool {
        matches!(self.task, Task::Search { .. })
    }

    /// A search nobody looks at any more is not worth the device. The link
    /// of an offer is: its page asks again later.
    fn wanted(&self, now: OffsetDateTime) -> bool {
        if self.is_search() {
            self.listed.is_some() || self.view.receiver_count() > 0
        } else {
            since(now, self.created) < 300
        }
    }

    fn words(&self) -> &str {
        match &self.task {
            Task::Search { words, .. } => words,
            Task::Link { title, .. } => title,
        }
    }

    fn fail(&self, error: SourceError) {
        self.view.send_modify(|view| view.error = Some(error));
    }
}

fn same_task(a: &Task, b: &Task) -> bool {
    match (a, b) {
        (Task::Search { words: a, .. }, Task::Search { words: b, .. }) => {
            matching_key(a) == matching_key(b)
        }
        (a, b) => a == b,
    }
}

#[derive(Default)]
struct Inner {
    devices: HashMap<DeviceId, Device>,
    jobs: Vec<Job>,
    codes: HashMap<PersonId, PairingCode>,
    wrong: VecDeque<OffsetDateTime>,
    /// Only those that hold for the terms this version shows.
    consents: HashMap<(PersonId, SourceId), StoreConsent>,
}

impl Inner {
    /// The person said yes to this store, and nothing stopped it since.
    fn allowed(&self, person: &PersonId, app: &SourceId) -> bool {
        self.consents
            .get(&(person.clone(), app.clone()))
            .is_some_and(|consent| consent.stop.is_none())
    }

    /// Ends whatever is being done for this person in this store. A list
    /// already whole stands.
    fn end(&self, person: &PersonId, app: &SourceId, error: &SourceError) {
        for job in &self.jobs {
            if job.person != *person || job.app != *app || !job.open() {
                continue;
            }
            if job.listed.is_some() {
                job.view.send_modify(|view| view.stage = Stage::Done);
            } else {
                job.fail(error.clone());
            }
        }
    }

    fn by_token(&mut self, token_hash: &str) -> Option<&mut Device> {
        // Hashes of 256-bit random tokens: comparing them tells nothing.
        self.devices
            .values_mut()
            .find(|device| device.record.token_hash == token_hash)
    }

    fn job(&mut self, id: &JobId) -> Option<&mut Job> {
        self.jobs.iter_mut().find(|job| job.id == *id)
    }

    /// Whatever this device held goes back to the queue.
    fn release(&mut self, id: &DeviceId, now: OffsetDateTime) {
        for job in &mut self.jobs {
            if job.by.as_ref() == Some(id) && job.open() {
                job.heard = OffsetDateTime::UNIX_EPOCH;
            }
        }
        self.tidy(now);
    }

    /// Gives back what a silent device held, and forgets what is over.
    fn tidy(&mut self, now: OffsetDateTime) {
        for job in &mut self.jobs {
            if job.by.is_none() || !job.open() || since(now, job.heard) <= LEASE_SECONDS {
                continue;
            }
            job.by = None;
            job.tries += 1;
            if job.listed.is_some() {
                // The list is whole; only links were left.
                job.view.send_modify(|view| view.stage = Stage::Done);
            } else if job.tries >= TRIES {
                job.fail(SourceError::new(
                    ErrorCode::UpstreamUnavailable,
                    "O aparelho parou de responder no meio da busca.",
                ));
            }
        }
        self.jobs.retain(|job| match job.listed {
            _ if job.failed() => job.view.receiver_count() > 0,
            Some(at) => job.open() || since(now, at) < MEMORY_SECONDS,
            None if job.stage() == Stage::Done => false,
            None => job.wanted(now),
        });
    }
}

pub(crate) struct Devices {
    inner: Mutex<Inner>,
    /// Told whenever work or devices come or go.
    pub(super) changed: Notify,
}

impl Devices {
    pub(crate) fn new(records: Vec<DeviceRecord>, consents: Vec<StoreConsent>) -> Self {
        let devices = Self {
            inner: Mutex::default(),
            changed: Notify::new(),
        };
        for record in records {
            devices.add(record);
        }
        for consent in consents {
            devices.allow(consent);
        }
        devices
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Nothing here panics half way through a change.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // ---- the yes of the person ---------------------------------------------

    pub(super) fn allow(&self, consent: StoreConsent) {
        let key = (consent.person_id.clone(), consent.app.clone());
        self.lock().consents.insert(key, consent);
        self.changed.notify_waiters();
    }

    /// The person solved what had stopped the store. False when the yes was
    /// taken back in the meantime.
    pub(super) fn resume(&self, person: &PersonId, app: &SourceId) -> bool {
        let mut inner = self.lock();
        let Some(consent) = inner.consents.get_mut(&(person.clone(), app.clone())) else {
            return false;
        };
        consent.stop = None;
        drop(inner);
        self.changed.notify_waiters();
        true
    }

    pub(super) fn withdraw(&self, person: &PersonId, app: &SourceId, error: &SourceError) {
        let mut inner = self.lock();
        inner.consents.remove(&(person.clone(), app.clone()));
        inner.end(person, app, error);
    }

    pub(super) fn consent(&self, person: &PersonId, app: &SourceId) -> Option<StoreConsent> {
        self.lock()
            .consents
            .get(&(person.clone(), app.clone()))
            .cloned()
    }

    pub(super) fn consents(&self, person: &PersonId) -> Vec<StoreConsent> {
        self.lock()
            .consents
            .values()
            .filter(|consent| consent.person_id == *person)
            .cloned()
            .collect()
    }

    // ---- codes and devices -------------------------------------------------

    pub(super) fn offer_code(&self, person: &PersonId, code: PairingCode) {
        self.lock().codes.insert(person.clone(), code);
    }

    pub(super) fn code_of(&self, person: &PersonId, now: OffsetDateTime) -> Option<PairingCode> {
        self.lock()
            .codes
            .get(person)
            .filter(|code| code.expires_at > now)
            .cloned()
    }

    pub(super) fn spend_code(
        &self,
        code: &str,
        now: OffsetDateTime,
    ) -> Result<PersonId, EngineError> {
        let mut inner = self.lock();
        inner.codes.retain(|_, held| held.expires_at > now);
        while inner.wrong.front().is_some_and(|at| since(now, *at) >= 60) {
            inner.wrong.pop_front();
        }
        if inner.wrong.len() >= WRONG_CODES_PER_MINUTE {
            return Err(EngineError::Coded {
                code: ErrorCode::TooManyRequests,
                message: "too many wrong codes; wait a minute".into(),
                retryable: true,
                retry_after_seconds: Some(60),
            });
        }
        let person = inner
            .codes
            .iter()
            .find(|(_, held)| held.code == code)
            .map(|(person, _)| person.clone());
        match person {
            Some(person) => {
                inner.codes.remove(&person);
                Ok(person)
            }
            None => {
                inner.wrong.push_back(now);
                Err(EngineError::coded(
                    ErrorCode::Unauthorized,
                    "the pairing code is wrong or expired",
                ))
            }
        }
    }

    pub(super) fn count(&self, person: &PersonId) -> usize {
        self.lock()
            .devices
            .values()
            .filter(|device| device.record.person_id == *person)
            .count()
    }

    pub(super) fn add(&self, record: DeviceRecord) {
        let device = Device {
            saved_seen: record.last_seen_at,
            need: None,
            record,
        };
        self.lock().devices.insert(device.record.id.clone(), device);
    }

    pub(super) fn remove(&self, id: &DeviceId, now: OffsetDateTime) {
        let mut inner = self.lock();
        inner.devices.remove(id);
        inner.release(id, now);
        drop(inner);
        self.changed.notify_waiters();
    }

    pub(super) fn has(&self, id: &DeviceId) -> bool {
        self.lock().devices.contains_key(id)
    }

    /// A provisional profile became a person: its devices go along.
    pub(crate) fn move_person(&self, from: &PersonId, to: &PersonId) {
        let mut inner = self.lock();
        for device in inner.devices.values_mut() {
            if device.record.person_id == *from {
                device.record.person_id = to.clone();
            }
        }
        if let Some(code) = inner.codes.remove(from) {
            inner.codes.insert(to.clone(), code);
        }
        let held: Vec<_> = inner
            .consents
            .extract_if(|(person, _), _| person == from)
            .collect();
        for ((_, app), mut consent) in held {
            consent.person_id = to.clone();
            // The person's own word stands over the one of the profile.
            inner.consents.entry((to.clone(), app)).or_insert(consent);
        }
        // Results already read belong to the profile that is gone.
        inner.jobs.retain(|job| job.person != *from);
    }

    pub(super) fn views(&self, person: &PersonId, now: OffsetDateTime) -> Vec<DeviceView> {
        let inner = self.lock();
        let mut mine: Vec<&Device> = inner
            .devices
            .values()
            .filter(|device| device.record.person_id == *person)
            .collect();
        mine.sort_by(|a, b| {
            (a.record.paired_at, &a.record.id).cmp(&(b.record.paired_at, &b.record.id))
        });
        mine.into_iter()
            .map(|device| {
                let online = device.online(now);
                DeviceView {
                    id: device.record.id.clone(),
                    name: device.record.name.clone(),
                    online,
                    busy: inner
                        .jobs
                        .iter()
                        .filter(|_| online)
                        .find(|job| job.open() && job.by.as_ref() == Some(&device.record.id))
                        .map(|job| job.words().to_owned()),
                    need: device.need.filter(|_| online),
                    apps: device
                        .record
                        .apps
                        .iter()
                        .map(|state| AppState {
                            need: state.need.or_else(|| {
                                let key = (person.clone(), state.app.clone());
                                let stop = inner.consents.get(&key)?.stop.as_ref()?;
                                (stop.device_id == device.record.id).then_some(stop.need)
                            }),
                            ..state.clone()
                        })
                        .collect(),
                    last_seen_at: device.record.last_seen_at,
                    last_search: device.record.last_search.clone(),
                }
            })
            .collect()
    }

    /// `None` when the person never said yes to this store, or has no device
    /// that knows it.
    pub(super) fn standing(
        &self,
        person: &PersonId,
        app: &SourceId,
        now: OffsetDateTime,
    ) -> Option<Standing> {
        let inner = self.lock();
        let consent = inner.consents.get(&(person.clone(), app.clone()))?;
        let mut found = None;
        for device in inner.devices.values() {
            if device.record.person_id != *person || device.app(app).is_none() {
                continue;
            }
            if let Some(stop) = &consent.stop {
                return Some(Standing::Needs(stop.need));
            }
            if !device.online(now) {
                found.get_or_insert_with(|| Standing::Away(device.record.name.clone()));
                continue;
            }
            match device.need {
                None => return Some(Standing::Ready),
                Some(need) => found = Some(Standing::Needs(need)),
            }
        }
        found
    }

    // ---- turns -------------------------------------------------------------

    /// A device asks for work: whatever it held before goes back. Returns the
    /// record when it is worth writing.
    pub(super) fn arrive(
        &self,
        token_hash: &str,
        turn: Turn,
        now: OffsetDateTime,
    ) -> Option<(DeviceId, Option<DeviceRecord>)> {
        let mut inner = self.lock();
        let device = inner.by_token(token_hash)?;
        device.need = turn.need;
        device.record.last_seen_at = Some(now);
        // Without the Android the program cannot know its applications.
        let apps_changed = turn.need != Some(Need::Unplugged) && device.record.apps != turn.apps;
        if apps_changed {
            device.record.apps = turn.apps;
            device.record.apps.truncate(40);
        }
        let stale = device
            .saved_seen
            .is_none_or(|at| since(now, at) >= SAVE_SEEN_SECONDS);
        let save = (apps_changed || stale).then(|| {
            device.saved_seen = Some(now);
            device.record.clone()
        });
        let id = device.record.id.clone();
        inner.release(&id, now);
        drop(inner);
        if apps_changed {
            self.changed.notify_waiters();
        }
        Some((id, save))
    }

    /// The oldest work this device can do. A search someone waits for comes
    /// before the link of an offer.
    pub(super) fn give(&self, id: &DeviceId, now: OffsetDateTime) -> Option<Work> {
        let mut guard = self.lock();
        let inner = &mut *guard;
        inner.tidy(now);
        let device = inner.devices.get_mut(id)?;
        device.record.last_seen_at = Some(now);
        let device = &inner.devices[id];
        if device.need.is_some() {
            return None;
        }
        let person = &device.record.person_id;
        let allowed: Vec<SourceId> = device
            .record
            .apps
            .iter()
            .map(|state| state.app.clone())
            .filter(|app| inner.allowed(person, app))
            .collect();
        let job = inner
            .jobs
            .iter_mut()
            .filter(|job| {
                job.by.is_none()
                    && job.open()
                    && job.listed.is_none()
                    && job.person == *person
                    && allowed.contains(&job.app)
                    && device.app(&job.app).is_some()
            })
            .min_by_key(|job| (!job.is_search(), job.created))?;
        job.by = Some(id.clone());
        job.heard = now;
        if job.is_search() {
            // The keys are names each device gives to what it reads.
            job.listings.clear();
        }
        Some(Work {
            id: job.id.clone(),
            app: job.app.clone(),
            task: job.task.clone(),
        })
    }

    // ---- reports -----------------------------------------------------------

    /// `None` for an unknown device; `Some(None)` when the work is not its
    /// any more.
    pub(super) fn hear(
        &self,
        token_hash: &str,
        job: &JobId,
        now: OffsetDateTime,
    ) -> Option<Option<Held>> {
        let mut inner = self.lock();
        let device = inner.by_token(token_hash)?;
        device.record.last_seen_at = Some(now);
        let (id, device_name) = (device.record.id.clone(), device.record.name.clone());
        let held = inner
            .job(job)
            .filter(|job| job.by.as_ref() == Some(&id) && job.open())
            .map(|job| {
                job.heard = now;
                Held {
                    person: job.person.clone(),
                    app: job.app.clone(),
                    device_name,
                }
            });
        Some(held)
    }

    pub(super) fn take_offers(&self, job: &JobId, read: Vec<(u32, ListingCard)>) {
        if read.is_empty() {
            return;
        }
        let mut inner = self.lock();
        let Some(job) = inner.job(job) else { return };
        for (key, card) in &read {
            job.listings.insert(*key, card.listing_id.clone());
        }
        job.view.send_modify(|view| {
            for (_, card) in read {
                // Read again after a device was lost, or twice in one list.
                if !view
                    .cards
                    .iter()
                    .any(|held| held.listing_id == card.listing_id)
                {
                    view.cards.push(card);
                }
            }
        });
    }

    pub(super) fn listing_of(&self, job: &JobId, key: u32) -> Option<ListingId> {
        self.lock().job(job)?.listings.get(&key).cloned()
    }

    /// Moves the work on.
    pub(super) fn advance(&self, id: &JobId, report: &Report, now: OffsetDateTime) -> Advance {
        let mut guard = self.lock();
        let inner = &mut *guard;
        let Some(job) = inner.jobs.iter_mut().find(|job| job.id == *id) else {
            return Advance::default();
        };
        let Some(device) = job.by.as_ref().and_then(|by| inner.devices.get_mut(by)) else {
            return Advance::default();
        };
        let app_name = device
            .app(&job.app)
            .map_or_else(|| job.app.to_string(), |state| state.name.clone());
        let mut save = None;
        let ends = report.stage != Stage::Reading && job.listed.is_none();
        let nothing =
            ends && !report.empty && job.is_search() && job.view.borrow().cards.is_empty();
        // A list that ended without offers and without the application saying
        // so is not an empty answer.
        let problem = report
            .problem
            .or_else(|| nothing.then_some(Need::UnknownScreen));
        if let Some(need) = problem {
            let (person, app, by) = (job.person.clone(), job.app.clone(), job.by.clone());
            if need.stops_the_store() {
                // Not on this device nor on another: it is the same account.
                let stop = Stop {
                    need,
                    device_id: device.record.id.clone(),
                    at: now,
                };
                let consent = inner.consents.get_mut(&(person.clone(), app.clone()));
                let consent = consent.map(|consent| {
                    consent.stop = Some(stop);
                    consent.clone()
                });
                inner.end(&person, &app, &need.error(&app_name));
                return Advance {
                    consent,
                    ..Advance::default()
                };
            }
            if matches!(need, Need::Unplugged | Need::Locked) {
                device.need = Some(need);
            } else if let Some(state) = device.record.apps.iter_mut().find(|s| s.app == app) {
                state.need = Some(need);
            }
            let another = inner.devices.values().any(|other| {
                Some(&other.record.id) != by.as_ref()
                    && other.record.person_id == person
                    && other.online(now)
                    && other.app(&app).is_some()
                    && other.need.is_none()
            });
            if job.listed.is_none() && another && job.tries + 1 < TRIES {
                job.by = None;
                job.tries += 1;
                self.changed.notify_waiters();
                return Advance::default();
            }
            if job.listed.is_none() {
                job.fail(need.error(&app_name));
            } else {
                job.view.send_modify(|view| view.stage = Stage::Done);
            }
        } else {
            if ends && job.is_search() {
                job.listed = Some(now);
                device.record.last_search = Some(LastSearch {
                    words: job.words().to_owned(),
                    app: job.app.clone(),
                    at: now,
                    found: u32::try_from(job.view.borrow().cards.len()).unwrap_or(u32::MAX),
                });
                device.saved_seen = Some(now);
                save = Some(device.record.clone());
            }
            // A report late on the way does not take the work back.
            if report.stage > job.stage() {
                job.view.send_modify(|view| view.stage = report.stage);
            }
        }
        let (person, open, wanted, links) = (
            job.person.clone(),
            job.open(),
            job.wanted(now),
            job.listed.is_some(),
        );
        // Links are read in the time left over: a search goes first.
        let waited_for = links
            && inner.jobs.iter().any(|other| {
                other.person == person
                    && other.by.is_none()
                    && other.is_search()
                    && other.open()
                    && other.listed.is_none()
            });
        let go_on = open && wanted && !waited_for;
        if open && !go_on {
            if let Some(job) = inner.job(id) {
                job.view.send_modify(|view| view.stage = Stage::Done);
            }
        }
        inner.tidy(now);
        Advance {
            go_on,
            device: save,
            consent: None,
        }
    }

    // ---- searches ------------------------------------------------------------

    /// Follows the work for this task: one in course, one still in memory, or
    /// a new one.
    pub(super) fn open(
        &self,
        person: &PersonId,
        app: &SourceId,
        task: Task,
        listing: Option<ListingId>,
        now: OffsetDateTime,
    ) -> watch::Receiver<JobView> {
        let mut inner = self.lock();
        inner.tidy(now);
        if let Some(job) = inner.jobs.iter().find(|job| {
            job.person == *person
                && job.app == *app
                && !job.failed()
                && (job.open() || job.listed.is_some())
                && same_task(&job.task, &task)
        }) {
            return job.view.subscribe();
        }
        let (view, follow) = watch::channel(JobView::default());
        inner.jobs.push(Job {
            id: JobId::parse(ulid(JobId::PREFIX)).expect("a ULID is a valid identifier"),
            person: person.clone(),
            app: app.clone(),
            task,
            created: now,
            by: None,
            heard: now,
            tries: 0,
            listed: None,
            listings: listing.into_iter().map(|id| (0, id)).collect(),
            view,
        });
        drop(inner);
        self.changed.notify_waiters();
        follow
    }

    /// Lets lost work go to another device; called while a search waits.
    pub(super) fn check(&self, now: OffsetDateTime) {
        let waiting = {
            let mut inner = self.lock();
            inner.tidy(now);
            inner
                .jobs
                .iter()
                .any(|job| job.by.is_none() && job.open() && job.listed.is_none())
        };
        if waiting {
            self.changed.notify_waiters();
        }
    }
}
