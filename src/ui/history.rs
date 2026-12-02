//! Coalesces history refreshes from startup, activation, and the player.
use crate::api::history::{Account, Page};
use crate::player::controller::player;
use crate::store;
use futures::future::{BoxFuture, FutureExt, Shared};
use crate::i18n::t;
use gpui_kit::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub type Snapshot = Arc<Result<Page, String>>;
pub type Refresh = Shared<BoxFuture<'static, Snapshot>>;
const MIN_REFRESH_INTERVAL: Duration = Duration::from_secs(10);
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct AccountHistory {
    pub account_key: Option<u64>,
    pub snapshot: Option<Snapshot>,
    requested_at: Option<Instant>,
    pending: Option<Refresh>,
    synced: bool,
}

impl Global for AccountHistory {}

pub fn refresh_current(cx: &mut App, browsing: bool) {
    let p = player(cx).read(cx);
    let protected_video = p
        .video
        .as_ref()
        .filter(|_| !p.loading && !p.paused)
        .map(|video| video.id.clone());
    refresh(cx, protected_video, browsing);
}

pub fn refresh_for_playback(cx: &mut App) -> Option<Refresh> {
    refresh(cx, None, false)
}

fn refresh(cx: &mut App, protected_video: Option<String>, browsing: bool) -> Option<Refresh> {
    let account = Account::current();
    let key = account.as_ref().map(Account::key);
    let current = cx.try_global::<AccountHistory>();
    if current.is_none_or(|state| state.account_key != key) {
        let switched = current.is_some();
        cx.set_global(AccountHistory {
            account_key: key,
            ..Default::default()
        });
        // what shows as watched follows the account
        if switched {
            reload_watched(cx);
        }
    }
    let account = account?;
    let recording_revision = store::history_recording_revision();
    if recording_revision.is_none() && !browsing {
        return None;
    }
    let state = cx.global::<AccountHistory>();
    if let Some(pending) = &state.pending {
        return Some(pending.clone());
    }
    if state
        .requested_at
        .is_some_and(|time| time.elapsed() < MIN_REFRESH_INTERVAL)
    {
        return None;
    }
    let include_older = !state.synced;
    let requested_at = Instant::now();
    let refresh = super::blocking(move || {
        let result = match recording_revision {
            Some(revision) => account.sync(protected_video.as_deref(), include_older, revision),
            None => account.page(None),
        };
        Arc::new(result.map_err(|error| error.to_string()))
    })
    .boxed()
    .shared();
    {
        let state = cx.global_mut::<AccountHistory>();
        state.requested_at = Some(requested_at);
        state.pending = Some(refresh.clone());
    }
    let pending = refresh.clone();
    cx.spawn(async move |cx| {
        let snapshot = pending.await;
        let _ = cx.update(|cx| {
            let active_key = Account::current().as_ref().map(Account::key);
            let state = cx.global_mut::<AccountHistory>();
            if state.account_key != key || state.requested_at != Some(requested_at) {
                return;
            }
            state.pending = None;
            if active_key != key {
                *state = AccountHistory {
                    account_key: active_key,
                    ..Default::default()
                };
                return;
            }
            let merged = recording_revision.is_some()
                && recording_revision == store::history_recording_revision()
                && snapshot.is_ok();
            state.synced |= merged;
            state.snapshot = Some(snapshot);
            if merged {
                reload_watched(cx);
                resume_backfill(cx);
            }
        });
    })
    .detach();
    Some(refresh)
}

/// Rereads the watched marks on thumbnails after history was merged.
fn reload_watched(cx: &mut App) {
    let mut progress = store::progress_map(crate::api::history::scope().as_deref());
    let p = player(cx).read(cx);
    if !p.paused && !p.loading && p.time > 0.0 {
        if let Some(video) = &p.video {
            progress.insert(video.id.clone(), (p.time, p.duration));
        }
    }
    if cx
        .try_global::<super::cards::Watched>()
        .is_none_or(|watched| watched.0 != progress)
    {
        cx.set_global(super::cards::Watched(progress));
        super::app::refresh_all_pages(cx);
    }
}

/// The video playing now: its position here is newer than the account's.
fn playing_video(cx: &App) -> Option<String> {
    let p = player(cx).read(cx);
    p.video.as_ref().filter(|_| !p.loading && !p.paused).map(|video| video.id.clone())
}

// ───────────────────────── whole-history backfill ─────────────────────────
//
// The regular refresh reads only the newest pages. A backfill walks the
// account's history to its end, a page at a time and slowly, and can be left
// and continued: where it got to is saved after every page.

const BACKFILL_KEY: &str = "history_backfill";
/// Between two pages, so a long history isn't read in a burst.
const BACKFILL_PAUSE: Duration = Duration::from_millis(1500);
/// A safety stop; YouTube keeps a few years of history at most.
const BACKFILL_MAX_PAGES: usize = 2000;
const BACKFILL_RETRIES: u32 = 3;

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct BackfillSaved {
    account: u64,
    /// The next page to read; `None` before the first one and after the last.
    token: Option<String>,
    after: i64,
    pages: usize,
    videos: usize,
    done: bool,
    /// Stopped from Settings: not continued on its own at the next launch.
    stopped: bool,
}

fn load_saved(account: u64) -> Option<BackfillSaved> {
    store::kv_get(BACKFILL_KEY)
        .and_then(|raw| serde_json::from_str::<BackfillSaved>(&raw).ok())
        .filter(|saved| saved.account == account)
}

fn save(saved: &BackfillSaved) {
    if let Ok(raw) = serde_json::to_string(saved) {
        store::kv_set(BACKFILL_KEY, &raw);
    }
}

#[derive(Default)]
pub struct Backfill {
    running: Option<Arc<std::sync::atomic::AtomicBool>>,
    error: Option<String>,
}

impl Global for Backfill {}

pub enum BackfillStatus {
    /// No account, or history isn't saved.
    Unavailable,
    NotStarted,
    Running { videos: usize },
    Paused { videos: usize, error: Option<String> },
    Done { videos: usize },
}

pub fn backfill_status(cx: &App) -> BackfillStatus {
    let Some(account) = Account::current().filter(|_| store::history_recording_revision().is_some()) else {
        return BackfillStatus::Unavailable;
    };
    let saved = load_saved(account.key());
    let state = cx.try_global::<Backfill>();
    let videos = saved.as_ref().map_or(0, |s| s.videos);
    if state.is_some_and(|s| s.running.is_some()) {
        return BackfillStatus::Running { videos };
    }
    match saved {
        None => BackfillStatus::NotStarted,
        Some(s) if s.done => BackfillStatus::Done { videos },
        Some(_) => BackfillStatus::Paused { videos, error: state.and_then(|s| s.error.clone()) },
    }
}

/// Reads the whole history again from the top, or continues where it stopped.
pub fn start_backfill(cx: &mut App) {
    let Some(account) = Account::current() else { return };
    let mut saved = load_saved(account.key()).unwrap_or(BackfillSaved { account: account.key(), ..Default::default() });
    if saved.done {
        saved = BackfillSaved { account: account.key(), ..Default::default() };
    }
    saved.stopped = false;
    save(&saved);
    run_backfill(account, saved, cx);
}

pub fn stop_backfill(cx: &mut App) {
    if let Some(stop) = cx.try_global::<Backfill>().and_then(|s| s.running.clone()) {
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(mut saved) = Account::current().and_then(|a| load_saved(a.key())) {
        saved.stopped = true;
        save(&saved);
    }
    cx.set_global(Backfill::default());
    cx.refresh_windows();
}

/// Continues a backfill the app was closed during.
fn resume_backfill(cx: &mut App) {
    if cx.try_global::<Backfill>().is_some_and(|s| s.running.is_some() || s.error.is_some()) {
        return;
    }
    let Some(account) = Account::current() else { return };
    if let Some(saved) = load_saved(account.key()).filter(|s| !s.done && !s.stopped) {
        run_backfill(account, saved, cx);
    }
}

fn run_backfill(account: Account, mut saved: BackfillSaved, cx: &mut App) {
    if cx.try_global::<Backfill>().is_some_and(|s| s.running.is_some()) {
        return;
    }
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    cx.set_global(Backfill { running: Some(stop.clone()), error: None });
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        let mut failures = 0;
        let mut read_this_run = 0;
        let error = loop {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            let Some(revision) = store::history_recording_revision() else {
                break Some(t("Watch history is off").to_string());
            };
            if Account::current().map(|a| a.key()) != Some(saved.account) {
                break None;
            }
            let protected = cx.update(|cx| playing_video(cx));
            let (token, after, page_account) = (saved.token.clone(), saved.after, account.clone());
            let result = super::blocking(move || page_account.backfill_page(token.as_deref(), after, protected.as_deref(), revision)).await;
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            match result {
                Ok(page) => {
                    failures = 0;
                    read_this_run += 1;
                    saved.after = page.after;
                    saved.pages += 1;
                    saved.videos += page.videos;
                    saved.token = page.continuation;
                    saved.done = saved.token.is_none() || saved.pages >= BACKFILL_MAX_PAGES;
                    save(&saved);
                    let (done, pages) = (saved.done, saved.pages);
                    let _ = cx.update(|cx| {
                        if done || pages % 5 == 0 {
                            reload_watched(cx);
                        }
                        cx.refresh_windows();
                    });
                    if done {
                        break None;
                    }
                }
                // A page token saved at an earlier launch may have expired:
                // start again from the top. The pages already read are known
                // now, so they go by quickly and the new ones still land below them.
                Err(_) if read_this_run == 0 && saved.token.is_some() => {
                    saved = BackfillSaved { account: saved.account, ..Default::default() };
                    save(&saved);
                    read_this_run = 1;
                }
                Err(error) => {
                    failures += 1;
                    if failures >= BACKFILL_RETRIES {
                        break Some(error.to_string());
                    }
                    cx.background_executor().timer(BACKFILL_PAUSE * 4 * failures).await;
                    continue;
                }
            }
            cx.background_executor().timer(BACKFILL_PAUSE).await;
        };
        let _ = cx.update(|cx| {
            if error.is_some() {
                eprintln!("streamtube: stopped reading the YouTube history: {}", error.as_deref().unwrap_or_default());
            }
            cx.set_global(Backfill { running: None, error });
            reload_watched(cx);
            cx.refresh_windows();
        });
    })
    .detach();
}
