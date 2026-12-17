use crate::{claim, risk, store};
use chrono::Timelike;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

const POLL: Duration = Duration::from_secs(15);
const RETRY: Duration = Duration::from_secs(5 * 60);
const ACCOUNT_GAP: Duration = Duration::from_secs(60 * 60);
const SLOW_GAP: Duration = Duration::from_secs(3 * 60 * 60);
const DAILY_LIMIT: u32 = 20;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
enum Outcome {
    Success,
    Failed,
    Cooling,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Attempt {
    revision: u64,
    at: i64,
    outcome: Outcome,
    hits: Option<usize>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProbeResult {
    revision: u64,
    plans: Vec<claim::ClaimPlan>,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    last_attempt: Option<Attempt>,
    results: HashMap<String, ProbeResult>,
}

#[derive(Default)]
struct Control {
    enabled: bool,
    generation: u64,
    snapshot: Snapshot,
}

#[derive(Default)]
pub(crate) struct ActivityProbe {
    control: Mutex<Control>,
    changed: Condvar,
}

impl ActivityProbe {
    fn control(&self) -> MutexGuard<'_, Control> {
        self.control.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        let mut control = self.control();
        if control.enabled != enabled {
            control.enabled = enabled;
            control.generation += 1;
            self.changed.notify_one();
        }
    }
}

#[tauri::command]
pub(crate) fn activity_probe_snapshot(probe: tauri::State<'_, ActivityProbe>) -> Snapshot {
    probe.control().snapshot.clone()
}

#[derive(Default)]
struct AccountSchedule {
    started: bool,
    last_success: Option<Instant>,
    retry_at: Option<Instant>,
    done: u32,
    seen: HashSet<(String, String)>,
}

impl AccountSchedule {
    fn due(&self, now: Instant, slow: bool, regular: bool) -> bool {
        if let Some(retry_at) = self.retry_at {
            return now >= retry_at;
        }
        let gap = if slow || self.done >= DAILY_LIMIT {
            SLOW_GAP
        } else {
            ACCOUNT_GAP
        };
        match self.last_success {
            None => true,
            Some(last) => regular && now.duration_since(last) >= gap,
        }
    }

    fn record(&mut self, now: Instant, result: &ProbeAttempt) {
        self.started = true;
        self.retry_at = match result {
            ProbeAttempt::Success(_) => {
                self.last_success = Some(now);
                self.done += 1;
                None
            }
            ProbeAttempt::Failed => Some(now + RETRY),
            ProbeAttempt::Cooling(wait) => Some(now + *wait),
        };
    }
}

enum ProbeAttempt {
    Success(Vec<claim::ClaimPlan>),
    Failed,
    Cooling(Duration),
}

fn log(detail: &str) {
    crate::flowlog::log("activity", "probe", detail);
    let _ = crate::append_rolling_log("probe.log", 500, detail);
}

fn probe_account(
    paths: &store::Paths,
    id: &str,
    still_enabled: impl FnOnce() -> bool,
) -> Option<ProbeAttempt> {
    let masked = crate::diag::mask_id(id);
    if risk::is_cooling(paths, id) {
        let seconds = risk::cooling_remaining_secs(paths, id).max(0) as u64 + 1;
        log(&format!("account={masked} cooling={seconds}s"));
        return Some(ProbeAttempt::Cooling(Duration::from_secs(seconds)));
    }
    let (account, mid) = match store::load_account(paths, id)
        .and_then(|account| store::ensure_virtual_device_mid(paths, id).map(|mid| (account, mid)))
    {
        Ok(account) => account,
        Err(_) => {
            log(&format!("account={masked} load failed"));
            return Some(ProbeAttempt::Failed);
        }
    };
    if !still_enabled() {
        return None;
    }
    crate::changelog::ensure_fresh(&paths.home);
    let (result, meta) = claim::probe_marketing_only(
        &paths.home,
        &account.credentials,
        account.config.as_ref(),
        Some(mid),
    );
    log(&format!(
        "account={masked} ok={} hits={} http={} code={} via={}",
        result.is_ok(),
        meta.count,
        meta.status,
        meta.code,
        meta.transport
    ));
    match result {
        Ok(mut plans) => {
            let now = chrono::Local::now().timestamp_millis();
            plans.retain(|plan| {
                plan.campaign
                    .as_ref()
                    .and_then(|campaign| campaign.ends_at)
                    .map_or(true, |end| end <= 0 || end >= now)
            });
            Some(ProbeAttempt::Success(plans))
        }
        Err(err) => {
            risk::observe_upstream_failure(paths, id, &err);
            let seconds = risk::cooling_remaining_secs(paths, id);
            if seconds > 0 {
                Some(ProbeAttempt::Cooling(Duration::from_secs(
                    seconds as u64 + 1,
                )))
            } else {
                Some(ProbeAttempt::Failed)
            }
        }
    }
}

fn sample_ms(min: u64, max: u64) -> Duration {
    let id = uuid::Uuid::new_v4();
    let sample = u16::from_le_bytes([id.as_bytes()[0], id.as_bytes()[1]]);
    Duration::from_millis(min + u64::from(sample) * (max - min) / u64::from(u16::MAX))
}

pub(crate) fn start(app: AppHandle, paths: store::Paths) {
    std::thread::spawn(move || run(app, paths));
}

fn run(app: AppHandle, paths: store::Paths) {
    let probe = app.state::<ActivityProbe>();
    let mut accounts = HashMap::<String, AccountSchedule>::new();
    let mut day = chrono::Local::now().date_naive();
    let mut next_round = Instant::now();
    let mut round_slots = 2;
    let mut next_request = Instant::now();
    let mut revision = 0;
    loop {
        let generation = {
            let control = probe.control();
            let control = match probe
                .changed
                .wait_while(control, |control| !control.enabled)
            {
                Ok(control) => control,
                Err(err) => err.into_inner(),
            };
            control.generation
        };

        let now = Instant::now();
        let local = chrono::Local::now();
        if local.date_naive() != day {
            day = local.date_naive();
            for account in accounts.values_mut() {
                account.done = 0;
            }
        }
        if now >= next_round {
            round_slots = 2;
        }
        let slow = (12..16).contains(&local.hour());
        let wait = next_request.saturating_duration_since(now);

        if wait.is_zero() {
            if let Ok(saved) = store::list_accounts(&paths) {
                let ids: HashSet<_> = saved.iter().map(|account| account.id.as_str()).collect();
                accounts.retain(|id, _| ids.contains(id.as_str()));
                probe
                    .control()
                    .snapshot
                    .results
                    .retain(|id, _| ids.contains(id.as_str()));
                for account in &saved {
                    accounts.entry(account.id.clone()).or_default();
                }
                if let Some(id) = saved
                    .iter()
                    .map(|account| &account.id)
                    .filter(|id| accounts[*id].due(now, slow, round_slots > 0))
                    .min_by_key(|id| (accounts[*id].started, accounts[*id].last_success))
                {
                    let schedule = accounts.get_mut(id).expect("registered account");
                    let initial = !schedule.started;
                    let regular = schedule.last_success.is_some() && schedule.retry_at.is_none();
                    let result = probe_account(&paths, id, || {
                        let control = probe.control();
                        control.enabled && control.generation == generation
                    });
                    if let Some(result) = result {
                        let finished = Instant::now();
                        if regular {
                            if round_slots == 2 {
                                next_round = finished + sample_ms(20 * 60_000, 25 * 60_000);
                            }
                            round_slots -= 1;
                        }
                        next_request = finished
                            + if initial {
                                sample_ms(1500, 3000)
                            } else {
                                sample_ms(20_000, 90_000)
                            };
                        let mut control = probe.control();
                        if control.enabled && control.generation == generation {
                            schedule.record(finished, &result);
                            revision += 1;
                            let (outcome, hits, tip) = match result {
                                ProbeAttempt::Success(plans) => {
                                    let mut tip = None;
                                    for plan in &plans {
                                        let campaign = plan.campaign.as_ref();
                                        let key = campaign
                                            .map(|c| c.campaign_id.clone())
                                            .unwrap_or_default();
                                        if schedule.seen.insert((key, plan.plan_id.clone()))
                                            && tip.is_none()
                                        {
                                            let title = campaign
                                                .map(|c| c.title.as_str())
                                                .filter(|title| !title.is_empty())
                                                .unwrap_or(&plan.name);
                                            tip = Some(title.to_string());
                                        }
                                    }
                                    let hits = plans.len();
                                    control
                                        .snapshot
                                        .results
                                        .insert(id.clone(), ProbeResult { revision, plans });
                                    (Outcome::Success, Some(hits), tip)
                                }
                                ProbeAttempt::Failed => (Outcome::Failed, None, None),
                                ProbeAttempt::Cooling(_) => (Outcome::Cooling, None, None),
                            };
                            control.snapshot.last_attempt = Some(Attempt {
                                revision,
                                at: chrono::Local::now().timestamp_millis(),
                                outcome,
                                hits,
                            });
                            if let Some(tip) = tip {
                                crate::update_activity_tip(&app, Some(tip));
                            }
                            drop(control);
                            let _ = app.emit_to("main", "activity-probe-updated", ());
                        } else {
                            schedule.retry_at = Some(finished + RETRY);
                        }
                    }
                    continue;
                }
            }
        }
        let control = probe.control();
        if control.generation == generation {
            let _ = probe
                .changed
                .wait_timeout(control, if wait.is_zero() { POLL } else { POLL.min(wait) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_and_cooldowns_retry_without_recording_success() {
        let now = Instant::now();
        let mut account = AccountSchedule::default();
        assert!(account.due(now, false, false));
        account.record(now, &ProbeAttempt::Failed);
        assert_eq!(account.done, 0);
        assert!(!account.due(now, false, true));
        assert!(account.due(now + RETRY, false, false));
        let cooldown = Duration::from_secs(900);
        account.record(now, &ProbeAttempt::Cooling(cooldown));
        assert!(!account.due(now + RETRY, false, true));
        assert!(account.due(now + cooldown, false, false));
    }

    #[test]
    fn successful_accounts_remain_eligible_for_new_activities() {
        let now = Instant::now();
        let mut account = AccountSchedule::default();
        account.record(now, &ProbeAttempt::Success(Vec::new()));
        assert_eq!(account.done, 1);
        assert!(!account.due(now + ACCOUNT_GAP, false, false));
        assert!(account.due(now + ACCOUNT_GAP, false, true));
        assert!(!account.due(now + ACCOUNT_GAP, true, true));
        account.done = DAILY_LIMIT;
        assert!(!account.due(now + ACCOUNT_GAP, false, true));
        assert!(account.due(now + SLOW_GAP, false, true));
    }
}
