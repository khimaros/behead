//! in-memory ring buffer for server logs and headunit input/sensor events,
//! shared by stderr logging and the web interface's live stream.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SERVER_LOG_LIMIT: usize = 1000;
const EVENT_LOG_LIMIT: usize = 1000;
const SECONDS_PER_DAY: u64 = 86_400;

pub const KIND_SERVER: &str = "server";
pub const KIND_EVENT: &str = "event";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: u64,
    pub time: String,
    pub kind: &'static str,
    pub text: String,
}

#[derive(Default)]
struct State {
    next_id: u64,
    server: VecDeque<Entry>,
    events: VecDeque<Entry>,
}

static BUFFER: OnceLock<(Mutex<State>, Condvar)> = OnceLock::new();

fn store() -> &'static (Mutex<State>, Condvar) {
    BUFFER.get_or_init(|| (Mutex::new(State::default()), Condvar::new()))
}

/// format a unix timestamp as UTC HH:MM:SS.mmm
fn clock(since_epoch: Duration) -> String {
    let day = since_epoch.as_secs() % SECONDS_PER_DAY;
    let ms = since_epoch.subsec_millis();
    format!("{:02}:{:02}:{:02}.{ms:03}", day / 3600, day / 60 % 60, day % 60)
}

fn push(kind: &'static str, text: String) {
    let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let (lock, changed) = store();
    let mut state = lock.lock().unwrap();
    state.next_id += 1;
    let entry = Entry { id: state.next_id, time: clock(since_epoch), kind, text };
    let (queue, limit) = match kind {
        KIND_EVENT => (&mut state.events, EVENT_LOG_LIMIT),
        _ => (&mut state.server, SERVER_LOG_LIMIT),
    };
    if queue.len() >= limit {
        queue.pop_front();
    }
    queue.push_back(entry);
    changed.notify_all();
}

/// write a server log line to stderr and keep it for the web interface
pub fn info(message: impl Into<String>) {
    let text = message.into();
    eprintln!("{text}");
    push(KIND_SERVER, text);
}

/// keep an input or sensor line for web clients that ask for events
pub fn event(message: impl Into<String>) {
    push(KIND_EVENT, message.into());
}

fn collect_after(state: &State, since: u64, include_events: bool) -> Vec<Entry> {
    let mut out: Vec<Entry> = state.server.iter().filter(|e| e.id > since).cloned().collect();
    if include_events {
        out.extend(state.events.iter().filter(|e| e.id > since).cloned());
        out.sort_by_key(|e| e.id);
    }
    out
}

/// every buffered entry currently retained, oldest first
pub fn snapshot(include_events: bool) -> Vec<Entry> {
    let (lock, _) = store();
    collect_after(&lock.lock().unwrap(), 0, include_events)
}

/// latest sequence id assigned so far (0 before any log line)
pub fn latest_id() -> u64 {
    let (lock, _) = store();
    lock.lock().unwrap().next_id
}

/// wait until entries newer than `since` arrive or `timeout` elapses
pub fn wait_since(since: u64, include_events: bool, timeout: Duration) -> Vec<Entry> {
    let (lock, changed) = store();
    let deadline = Instant::now() + timeout;
    let mut state = lock.lock().unwrap();
    loop {
        let entries = collect_after(&state, since, include_events);
        if !entries.is_empty() {
            return entries;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return entries;
        };
        let (guard, wait) = changed.wait_timeout(state, remaining).unwrap();
        state = guard;
        if wait.timed_out() {
            return collect_after(&state, since, include_events);
        }
    }
}

/// drop all buffered entries while keeping sequence ids monotonic
pub fn clear() {
    let (lock, _) = store();
    let mut state = lock.lock().unwrap();
    state.server.clear();
    state.events.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_utc_clock() {
        assert_eq!(clock(Duration::from_millis(3_723_045)), "01:02:03.045");
        assert_eq!(clock(Duration::from_secs(SECONDS_PER_DAY + 65)), "00:01:05.000");
    }

    #[test]
    fn wait_since_ignores_input_events_when_excluded() {
        let since = snapshot(true).last().map_or(0, |e| e.id);
        let waiter = std::thread::spawn(move || {
            let start = std::time::Instant::now();
            let batch = wait_since(since, false, Duration::from_millis(200));
            (batch, start.elapsed())
        });
        std::thread::sleep(Duration::from_millis(20));
        event("touch down 0 0:10,20");
        let (batch, elapsed) = waiter.join().unwrap();
        assert!(batch.is_empty());
        assert!(elapsed >= Duration::from_millis(180), "woke early after {elapsed:?}");
    }
}
