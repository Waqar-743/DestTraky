mod tray;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{Local, NaiveDate};
use pulsetrack_core::analytics::{
    build_dashboard_summary, calculate_productivity_score, compute_previous_range,
};
use pulsetrack_core::db::Database;
use pulsetrack_core::export::{export_sessions_csv, export_structured_json};
use pulsetrack_core::focus::{compute_focus_streak, FocusEngine};
use pulsetrack_core::limits::{evaluate_daily_limits, LimitAlertTracker};
use pulsetrack_core::models::{
    ActivitySession, AppSettings, Category, CategoryRule, DailyLimit, DailyLimitStatus,
    DashboardSummary, FocusConfig, FocusRuntimeState, FocusSessionRecord, IgnoreRule,
    LiveTrackingStatus, ProductivityKind, RuleTestResult,
};
use pulsetrack_core::platform::create_platform_monitor;
use pulsetrack_core::models::MAX_LABEL_LEN;
use pulsetrack_core::rules::{test_rule_evaluation, validate_pattern};
use pulsetrack_core::tracker::{
    merge_live_sessions, split_session_by_midnight, ActiveBuffer, ActivityTracker,
};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_notification::NotificationExt;

pub struct AppState {
    pub db: Arc<Mutex<Database>>,
    pub tracker: Arc<Mutex<ActivityTracker>>,
    pub focus: Arc<Mutex<FocusEngine>>,
    pub live: Arc<Mutex<LiveTrackingStatus>>,
    pub quitting: Arc<AtomicBool>,
    pub data_dirty: Arc<AtomicBool>,
}

/// Poison-tolerant lock. A panic on one thread (e.g. the background tracker) previously poisoned
/// the mutex and turned every later `.lock().unwrap()` into a panic, bricking the whole app until
/// restart. The guarded data stays consistent for our use, so recover the guard instead.
pub(crate) fn lk<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Longest accepted date range for queries/exports (~10 years). Bounds the per-day bucket loop in
/// analytics, which previously could be driven to millions of iterations by a crafted range.
const MAX_RANGE_DAYS: i64 = 3_660;
const MAX_TITLE_LEN: usize = 256;
const MAX_TEST_INPUT_LEN: usize = 2_048;

fn validate_range(start_date: &str, end_date: &str) -> Result<(), String> {
    let start = NaiveDate::parse_from_str(start_date, "%Y-%m-%d")
        .map_err(|_| "Invalid start date (expected YYYY-MM-DD)".to_string())?;
    let end = NaiveDate::parse_from_str(end_date, "%Y-%m-%d")
        .map_err(|_| "Invalid end date (expected YYYY-MM-DD)".to_string())?;
    if end < start {
        return Err("End date must be on or after start date".into());
    }
    if (end - start).num_days() > MAX_RANGE_DAYS {
        return Err("Date range is too large".into());
    }
    Ok(())
}

fn validate_tag(tag: &Option<String>) -> Result<Option<String>, String> {
    match tag.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(t) if t.len() > MAX_LABEL_LEN => Err("Tag is too long (max 128 characters)".into()),
        Some(t) => Ok(Some(t.to_string())),
    }
}

/// Pause / resume tracking. Shared by the `set_paused` command and the tray menu so both paths
/// persist the flushed session, mark cached data dirty and push the new state to the UI.
pub(crate) fn apply_pause(app: &AppHandle, state: &AppState, paused: bool) -> Result<LiveTrackingStatus, String> {
    let now_ms = Local::now().timestamp_millis();
    let flushed = lk(&state.tracker).set_paused(paused, now_ms);
    if !flushed.is_empty() {
        lk(&state.db).upsert_sessions(&flushed).map_err(|e| e.to_string())?;
    }
    state.data_dirty.store(true, Ordering::SeqCst);
    let live = {
        let mut l = lk(&state.live);
        l.paused = paused;
        if paused {
            l.is_idle = false;
            l.active_duration_secs = 0;
        }
        l.clone()
    };
    let _ = app.emit("pulsetrack:live", &live);
    let _ = app.emit("pulsetrack:paused", paused);
    tray::refresh_tray_labels(app, state);
    Ok(live)
}

/// Persist the in-memory session on shutdown so the last minute of activity is never lost.
pub(crate) fn flush_on_exit(state: &AppState) {
    state.quitting.store(true, Ordering::SeqCst);
    let now_ms = Local::now().timestamp_millis();
    let flushed = lk(&state.tracker).shutdown(now_ms);
    if !flushed.is_empty() {
        let _ = lk(&state.db).upsert_sessions(&flushed);
    }
}

fn query_sessions_with_live(
    state: &AppState,
    start_date: &str,
    end_date: &str,
) -> Result<Vec<ActivitySession>, String> {
    let stored = lk(&state.db)
        .query_sessions(start_date, end_date)
        .map_err(|e| e.to_string())?;
    let now_ms = Local::now().timestamp_millis();
    let live_snapshot = lk(&state.tracker).active_snapshot(now_ms);
    Ok(merge_live_sessions(&stored, &live_snapshot, start_date, end_date))
}

#[tauri::command]
fn get_live_status(state: State<AppState>) -> Result<LiveTrackingStatus, String> {
    Ok(lk(&state.live).clone())
}

#[tauri::command]
fn set_paused(app: AppHandle, state: State<AppState>, paused: bool) -> Result<LiveTrackingStatus, String> {
    apply_pause(&app, &state, paused)
}

#[tauri::command(async)]
fn get_dashboard_summary(
    state: State<AppState>,
    start_date: String,
    end_date: String,
) -> Result<DashboardSummary, String> {
    validate_range(&start_date, &end_date)?;
    let (prev_start, prev_end) = compute_previous_range(&start_date, &end_date)?;
    let current = query_sessions_with_live(&state, &start_date, &end_date)?;
    let (previous, categories, settings, icons) = {
        let db = lk(&state.db);
        (
            db.query_sessions(&prev_start, &prev_end).map_err(|e| e.to_string())?,
            db.list_categories().map_err(|e| e.to_string())?,
            db.load_settings().map_err(|e| e.to_string())?,
            db.load_all_icons().map_err(|e| e.to_string())?,
        )
    };

    Ok(build_dashboard_summary(
        &start_date,
        &end_date,
        &prev_start,
        &prev_end,
        &current,
        &previous,
        &categories,
        settings.context_switch_debounce_secs,
        &icons,
    ))
}

#[tauri::command(async)]
fn get_sessions(
    state: State<AppState>,
    start_date: String,
    end_date: String,
) -> Result<Vec<ActivitySession>, String> {
    validate_range(&start_date, &end_date)?;
    query_sessions_with_live(&state, &start_date, &end_date)
}

#[tauri::command]
fn list_categories(state: State<AppState>) -> Result<Vec<Category>, String> {
    lk(&state.db).list_categories().map_err(|e| e.to_string())
}

#[tauri::command]
fn save_category(state: State<AppState>, category: Category) -> Result<Vec<Category>, String> {
    let mut category = category.validated()?;
    let db = lk(&state.db);
    // Only seeded categories are system categories; the webview must not mint new undeletable ones.
    if !db.category_exists(&category.id).map_err(|e| e.to_string())? {
        category.is_system = false;
    }
    db.save_category(&category).map_err(|e| e.to_string())?;
    state.data_dirty.store(true, Ordering::SeqCst);
    db.list_categories().map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_category(state: State<AppState>, id: String) -> Result<Vec<Category>, String> {
    let db = lk(&state.db);
    db.delete_category(&id).map_err(|e| e.to_string())?;
    state.data_dirty.store(true, Ordering::SeqCst);
    db.list_categories().map_err(|e| e.to_string())
}

#[tauri::command]
fn list_rules(state: State<AppState>) -> Result<Vec<CategoryRule>, String> {
    lk(&state.db).list_rules().map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn save_rule(state: State<AppState>, rule: CategoryRule) -> Result<Vec<CategoryRule>, String> {
    let mut rule = rule;
    validate_pattern(&rule.pattern, rule.is_regex)?;
    rule.pattern = rule.pattern.trim().to_string();
    rule.tag = validate_tag(&rule.tag)?;
    rule.priority = rule.priority.clamp(-1_000, 1_000);
    let db = lk(&state.db);
    if !db.category_exists(&rule.category_id).map_err(|e| e.to_string())? {
        return Err("Rule points at an unknown category".into());
    }
    db.save_rule(&rule).map_err(|e| e.to_string())?;
    let _ = db.recategorize_all_sessions();
    state.data_dirty.store(true, Ordering::SeqCst);
    db.list_rules().map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn delete_rule(state: State<AppState>, id: String) -> Result<Vec<CategoryRule>, String> {
    let db = lk(&state.db);
    db.delete_rule(&id).map_err(|e| e.to_string())?;
    let _ = db.recategorize_all_sessions();
    state.data_dirty.store(true, Ordering::SeqCst);
    db.list_rules().map_err(|e| e.to_string())
}

#[tauri::command]
fn list_ignore_rules(state: State<AppState>) -> Result<Vec<IgnoreRule>, String> {
    lk(&state.db).list_ignore_rules().map_err(|e| e.to_string())
}

#[tauri::command]
fn save_ignore_rule(state: State<AppState>, rule: IgnoreRule) -> Result<Vec<IgnoreRule>, String> {
    let mut rule = rule;
    validate_pattern(&rule.pattern, rule.is_regex)?;
    rule.pattern = rule.pattern.trim().to_string();
    let db = lk(&state.db);
    db.save_ignore_rule(&rule).map_err(|e| e.to_string())?;
    state.data_dirty.store(true, Ordering::SeqCst);
    db.list_ignore_rules().map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_ignore_rule(state: State<AppState>, id: String) -> Result<Vec<IgnoreRule>, String> {
    let db = lk(&state.db);
    db.delete_ignore_rule(&id).map_err(|e| e.to_string())?;
    state.data_dirty.store(true, Ordering::SeqCst);
    db.list_ignore_rules().map_err(|e| e.to_string())
}

#[tauri::command]
fn list_limit_statuses(state: State<AppState>) -> Result<Vec<DailyLimitStatus>, String> {
    let today = Local::now().format("%Y-%m-%d").to_string();
    let sessions = query_sessions_with_live(&state, &today, &today)?;
    let (limits, categories) = {
        let db = lk(&state.db);
        (
            db.list_limits().map_err(|e| e.to_string())?,
            db.list_categories().map_err(|e| e.to_string())?,
        )
    };
    Ok(evaluate_daily_limits(&limits, &sessions, &categories))
}

#[tauri::command]
fn save_limit(state: State<AppState>, limit: DailyLimit) -> Result<Vec<DailyLimitStatus>, String> {
    let limit = limit.validated()?;
    {
        let db = lk(&state.db);
        if limit.target_type == pulsetrack_core::models::LimitTargetType::Category
            && !db.category_exists(&limit.target_value).map_err(|e| e.to_string())?
        {
            return Err("Limit points at an unknown category".into());
        }
        db.save_limit(&limit).map_err(|e| e.to_string())?;
    }
    state.data_dirty.store(true, Ordering::SeqCst);
    list_limit_statuses(state)
}

#[tauri::command]
fn delete_limit(state: State<AppState>, id: String) -> Result<Vec<DailyLimitStatus>, String> {
    {
        let db = lk(&state.db);
        db.delete_limit(&id).map_err(|e| e.to_string())?;
    }
    state.data_dirty.store(true, Ordering::SeqCst);
    list_limit_statuses(state)
}

#[tauri::command]
fn get_focus_state(state: State<AppState>) -> Result<FocusRuntimeState, String> {
    Ok(lk(&state.focus).runtime_state())
}

#[tauri::command]
fn focus_start(app: AppHandle, state: State<AppState>) -> Result<FocusRuntimeState, String> {
    let now_ms = Local::now().timestamp_millis();
    let rt = {
        let mut focus = lk(&state.focus);
        focus.start_focus(now_ms);
        focus.runtime_state()
    };
    let _ = app.emit("pulsetrack:focus", &rt);
    tray::refresh_tray_labels(&app, &state);
    Ok(rt)
}

#[tauri::command]
fn focus_pause(app: AppHandle, state: State<AppState>) -> Result<FocusRuntimeState, String> {
    let rt = {
        let mut focus = lk(&state.focus);
        focus.pause();
        focus.runtime_state()
    };
    let _ = app.emit("pulsetrack:focus", &rt);
    tray::refresh_tray_labels(&app, &state);
    Ok(rt)
}

#[tauri::command]
fn focus_resume(app: AppHandle, state: State<AppState>) -> Result<FocusRuntimeState, String> {
    let now_ms = Local::now().timestamp_millis();
    let rt = {
        let mut focus = lk(&state.focus);
        focus.resume(now_ms);
        focus.runtime_state()
    };
    let _ = app.emit("pulsetrack:focus", &rt);
    tray::refresh_tray_labels(&app, &state);
    Ok(rt)
}

#[tauri::command]
fn focus_reset(app: AppHandle, state: State<AppState>) -> Result<FocusRuntimeState, String> {
    let rt = {
        let mut focus = lk(&state.focus);
        focus.reset();
        focus.runtime_state()
    };
    let _ = app.emit("pulsetrack:focus", &rt);
    tray::refresh_tray_labels(&app, &state);
    Ok(rt)
}

#[tauri::command]
fn update_focus_config(
    state: State<AppState>,
    config: FocusConfig,
) -> Result<FocusRuntimeState, String> {
    let config = config.sanitized();
    lk(&state.db)
        .save_focus_config(&config)
        .map_err(|e| e.to_string())?;
    let mut focus = lk(&state.focus);
    focus.update_config(config);
    Ok(focus.runtime_state())
}

#[tauri::command(async)]
fn list_focus_sessions(
    state: State<AppState>,
    start_date: String,
    end_date: String,
) -> Result<Vec<FocusSessionRecord>, String> {
    validate_range(&start_date, &end_date)?;
    lk(&state.db)
        .list_focus_sessions(&start_date, &end_date)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_settings(state: State<AppState>) -> Result<AppSettings, String> {
    lk(&state.db).load_settings().map_err(|e| e.to_string())
}

#[tauri::command]
fn save_settings(
    app: AppHandle,
    state: State<AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    let settings = settings.sanitized();
    lk(&state.db)
        .save_settings(&settings)
        .map_err(|e| e.to_string())?;
    state.data_dirty.store(true, Ordering::SeqCst);

    // Sync Windows login auto-start cleanly
    let autostart = app.autolaunch();
    if settings.auto_start_login {
        let _ = autostart.enable();
    } else {
        let _ = autostart.disable();
    }

    Ok(settings)
}

// NOTE: must stay `async` — `blocking_save_file` deadlocks / freezes the UI when called on the
// main thread, which is where non-async Tauri commands run.
#[tauri::command(async)]
fn export_data(
    app: AppHandle,
    state: State<AppState>,
    format: String,
    start_date: String,
    end_date: String,
) -> Result<Option<String>, String> {
    validate_range(&start_date, &end_date)?;
    let (prev_start, prev_end) = compute_previous_range(&start_date, &end_date)?;
    let sessions = query_sessions_with_live(&state, &start_date, &end_date)?;
    let (content, default_name, ext) = {
        let db = lk(&state.db);
        let categories = db.list_categories().map_err(|e| e.to_string())?;
        if format.eq_ignore_ascii_case("json") {
            let prev = db.query_sessions(&prev_start, &prev_end).map_err(|e| e.to_string())?;
            let settings = db.load_settings().map_err(|e| e.to_string())?;
            let icons = db.load_all_icons().map_err(|e| e.to_string())?;
            let summary = build_dashboard_summary(
                &start_date,
                &end_date,
                &prev_start,
                &prev_end,
                &sessions,
                &prev,
                &categories,
                settings.context_switch_debounce_secs,
                &icons,
            );
            let json = export_structured_json(&summary, &sessions).map_err(|e| e.to_string())?;
            (json, format!("desttraky_{start_date}_to_{end_date}.json"), "json")
        } else {
            let csv = export_sessions_csv(&sessions, &categories);
            (csv, format!("desttraky_{start_date}_to_{end_date}.csv"), "csv")
        }
    };

    let file_path = app
        .dialog()
        .file()
        .set_file_name(&default_name)
        .add_filter(ext.to_uppercase(), &[ext])
        .blocking_save_file();

    let Some(path) = file_path else {
        return Ok(None);
    };

    let path_buf = path.into_path().map_err(|e| e.to_string())?;
    std::fs::write(&path_buf, content).map_err(|e| e.to_string())?;
    Ok(Some(path_buf.to_string_lossy().to_string()))
}

#[tauri::command]
fn log_manual_session(
    state: State<AppState>,
    title: String,
    category_id: String,
    duration_mins: i64,
    tag: Option<String>,
) -> Result<ActivitySession, String> {
    let title = title.trim().to_string();
    if title.is_empty() || title.len() > MAX_TITLE_LEN {
        return Err("Task title must be 1-256 characters".into());
    }
    let tag = validate_tag(&tag)?;
    if !lk(&state.db).category_exists(&category_id).map_err(|e| e.to_string())? {
        return Err("Unknown category".into());
    }
    // Clamp to one day: unbounded minutes overflowed `mins * 60 * 1000`.
    let dur_secs = duration_mins.clamp(1, 24 * 60) * 60;
    let now_ms = Local::now().timestamp_millis();
    let start_ts = now_ms - dur_secs * 1000;
    let mut tags = vec!["manual".to_string()];
    if let Some(t) = &tag {
        tags.push(t.clone());
    }
    let buffer = ActiveBuffer {
        id: uuid::Uuid::new_v4().to_string(),
        app_name: "Manual Task".to_string(),
        process_name: "manual".to_string(),
        window_title: title,
        domain_context: tag,
        category_id,
        start_ts,
        last_active_ts: now_ms,
        last_checkpoint_ts: now_ms,
        icon_key: None,
        tags,
    };
    // Split at local midnight: a 2h task logged at 00:30 previously stored 1.5h of yesterday under today.
    let mut segments = split_session_by_midnight(&buffer, now_ms);
    for seg in &mut segments {
        seg.is_manual = true;
    }
    lk(&state.db).upsert_sessions(&segments).map_err(|e| e.to_string())?;
    state.data_dirty.store(true, Ordering::SeqCst);
    segments.pop().ok_or_else(|| "Failed to log task".to_string())
}

#[tauri::command]
fn test_rule_match(
    state: State<AppState>,
    app_name: String,
    window_title: String,
) -> Result<RuleTestResult, String> {
    if app_name.len() > MAX_TEST_INPUT_LEN || window_title.len() > MAX_TEST_INPUT_LEN {
        return Err("Sandbox input is too long".into());
    }
    let db = lk(&state.db);
    let rules = db.list_rules().map_err(|e| e.to_string())?;
    let ignores = db.list_ignore_rules().map_err(|e| e.to_string())?;
    let proc_name = format!("{}.exe", app_name.trim().replace(' ', ""));
    Ok(test_rule_evaluation(
        &app_name,
        &proc_name,
        &window_title,
        &rules,
        &ignores,
        Local::now().timestamp_millis(),
    ))
}

#[tauri::command(async)]
fn clear_all_data(state: State<AppState>) -> Result<(), String> {
    lk(&state.tracker).current = None;
    lk(&state.db)
        .clear_all_activity_data()
        .map_err(|e| e.to_string())?;
    state.data_dirty.store(true, Ordering::SeqCst);
    Ok(())
}

fn spawn_background_monitor(app: AppHandle, state: AppState) {
    let icon_cache_dir = app
        .path()
        .app_local_data_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("desttraky"))
        .join("icons");

    std::thread::spawn(move || {
        let mut monitor = create_platform_monitor(icon_cache_dir);
        let mut limit_alerts = LimitAlertTracker::default();
        let mut tick_counter: u64 = 0;

        let mut cached_today_date = String::new();
        let mut settings = AppSettings::default();
        let mut rules: Vec<CategoryRule> = Vec::new();
        let mut ignore_rules: Vec<IgnoreRule> = Vec::new();
        let mut categories: Vec<Category> = Vec::new();
        let mut limits: Vec<DailyLimit> = Vec::new();
        let mut cached_today_stored: Vec<ActivitySession> = Vec::new();

        loop {
            if state.quitting.load(Ordering::SeqCst) {
                break;
            }
            tick_counter += 1;
            let now_ms = Local::now().timestamp_millis();
            let today = Local::now().format("%Y-%m-%d").to_string();

            let sample = monitor.sample_foreground();

            // Persist any newly extracted app icon
            while let Some((icon_key, data_url)) = monitor.take_new_icon() {
                let _ = lk(&state.db).save_icon(&icon_key, &data_url, now_ms);
            }

            // Reload config & stored today sessions ONLY when dirty or when the local date changes
            // (eliminates 6 redundant SQLite queries every second during steady-state tracking).
            let needs_reload = cached_today_date != today
                || state.data_dirty.swap(false, Ordering::SeqCst);
            if needs_reload {
                let db = lk(&state.db);
                settings = db.load_settings().unwrap_or_default();
                rules = db.list_rules().unwrap_or_default();
                ignore_rules = db.list_ignore_rules().unwrap_or_default();
                categories = db.list_categories().unwrap_or_default();
                limits = db.list_limits().unwrap_or_default();
                cached_today_stored = db.query_sessions(&today, &today).unwrap_or_default();
                cached_today_date = today.clone();
            }

            let (out, live_snapshot, paused) = {
                let mut tracker = lk(&state.tracker);
                let out = tracker.tick(now_ms, sample, &settings, &rules, &ignore_rules);
                let snap = tracker.active_snapshot(now_ms);
                (out, snap, tracker.paused)
            };

            // Persist ONLY transitions and periodic checkpoints (never every 1s)
            if !out.flushed.is_empty() || !out.checkpoint.is_empty() {
                let db = lk(&state.db);
                if !out.flushed.is_empty() {
                    let _ = db.upsert_sessions(&out.flushed);
                }
                if !out.checkpoint.is_empty() {
                    let _ = db.upsert_sessions(&out.checkpoint);
                }
                cached_today_stored = db.query_sessions(&today, &today).unwrap_or_default();
            }

            // Deduplicated live merge: replaces any already-checkpointed row by session ID
            // so long sessions (e.g. 32+ min in Chrome) are NEVER double-counted and update every 1s.
            let live_today_sessions =
                merge_live_sessions(&cached_today_stored, &live_snapshot, &today, &today);
            let today_total_secs: i64 = live_today_sessions
                .iter()
                .map(|s| s.duration_secs.max(0))
                .sum();
            let today_score = calculate_productivity_score(&live_today_sessions, &categories);

            let live_status = {
                let mut live = lk(&state.live);
                live.paused = paused;
                live.is_idle = out.is_idle;
                live.is_fullscreen_suppressed = out.is_fullscreen_suppressed;
                live.active_app = out.active_app.clone();
                live.active_title = out.active_title.clone();
                live.active_context = out.active_context.clone();
                live.active_category_id = out.active_category_id.clone();
                live.active_duration_secs = out.active_duration_secs;
                live.today_total_secs = today_total_secs;
                live.today_score = today_score;
                live.clone()
            };

            // Check daily limits every 5 seconds against live merged today sessions
            if tick_counter % 5 == 0 && !limits.is_empty() {
                let statuses = evaluate_daily_limits(&limits, &live_today_sessions, &categories);
                let alerts = limit_alerts.check_alerts(&today, now_ms, &statuses);
                for alert in alerts {
                    let _ = app
                        .notification()
                        .builder()
                        .title(&alert.title)
                        .body(&alert.body)
                        .show();
                    let _ = app.emit("pulsetrack:alert", &alert);
                }
            }

            // Tick Focus timer & check distraction alerts
            let (focus_state, focus_completed_rec, focus_alerts) = {
                let mut focus = lk(&state.focus);
                let (rec, done_alert) = focus.tick_1s(now_ms);
                let mut alerts = Vec::new();
                if let Some(a) = done_alert {
                    alerts.push(a);
                }
                if let (Some(app_name), Some(cat_id)) = (&out.active_app, &out.active_category_id) {
                    let kind = categories
                        .iter()
                        .find(|c| &c.id == cat_id)
                        .map(|c| c.kind)
                        .unwrap_or(ProductivityKind::Neutral);
                    if let Some(dist_alert) = focus.check_distraction(app_name, kind, now_ms) {
                        alerts.push(dist_alert);
                    }
                }
                (focus.runtime_state(), rec, alerts)
            };

            if let Some(rec) = focus_completed_rec {
                let db = lk(&state.db);
                let _ = db.save_focus_session(&rec);
                let dates = db.list_completed_focus_dates().unwrap_or_default();
                let streak = compute_focus_streak(&dates, Local::now().date_naive());
                lk(&state.focus).current_streak_days = streak;
            }

            for alert in focus_alerts {
                let _ = app
                    .notification()
                    .builder()
                    .title(&alert.title)
                    .body(&alert.body)
                    .show();
                let _ = app.emit("pulsetrack:alert", &alert);
            }

            // Only push UI events when main window is visible to minimize overhead when minimized to tray
            let window_visible = app
                .get_webview_window("main")
                .and_then(|w| w.is_visible().ok())
                .unwrap_or(false);
            if window_visible {
                let _ = app.emit("pulsetrack:live", &live_status);
                if focus_state.running {
                    let _ = app.emit("pulsetrack:focus", &focus_state);
                }
            }

            if tick_counter % 15 == 0 {
                tray::refresh_tray_labels(&app, &state);
            }

            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .setup(|app| {
            let data_dir = app
                .path()
                .app_local_data_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("desttraky"));
            let db_path = data_dir.join("desttraky.db");
            let db = Database::open(&db_path).expect("Failed to open local DestTraky SQLite DB");

            let focus_cfg = db.load_focus_config().unwrap_or_default();
            let today = Local::now().format("%Y-%m-%d").to_string();
            let completed_today = db
                .list_focus_sessions(&today, &today)
                .map(|v| v.into_iter().filter(|s| s.completed).count() as u32)
                .unwrap_or(0);
            let completed_dates = db.list_completed_focus_dates().unwrap_or_default();
            let streak = compute_focus_streak(&completed_dates, Local::now().date_naive());

            let state = AppState {
                db: Arc::new(Mutex::new(db)),
                tracker: Arc::new(Mutex::new(ActivityTracker::new())),
                focus: Arc::new(Mutex::new(FocusEngine::new(
                    focus_cfg,
                    completed_today,
                    streak,
                ))),
                live: Arc::new(Mutex::new(LiveTrackingStatus {
                    paused: false,
                    is_idle: false,
                    is_fullscreen_suppressed: false,
                    active_app: None,
                    active_title: None,
                    active_context: None,
                    active_category_id: None,
                    active_duration_secs: 0,
                    today_total_secs: 0,
                    today_score: None,
                })),
                quitting: Arc::new(AtomicBool::new(false)),
                data_dirty: Arc::new(AtomicBool::new(true)),
            };

            let bg_state = AppState {
                db: Arc::clone(&state.db),
                tracker: Arc::clone(&state.tracker),
                focus: Arc::clone(&state.focus),
                live: Arc::clone(&state.live),
                quitting: Arc::clone(&state.quitting),
                data_dirty: Arc::clone(&state.data_dirty),
            };

            app.manage(state);
            tray::setup_tray(app.handle())?;
            spawn_background_monitor(app.handle().clone(), bg_state);
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                if let Some(state) = app.try_state::<AppState>() {
                    if state.quitting.load(Ordering::SeqCst) {
                        return;
                    }
                    let minimize = lk(&state.db)
                        .load_settings()
                        .map(|s| s.minimize_to_tray)
                        .unwrap_or(true);
                    if minimize {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_live_status,
            set_paused,
            get_dashboard_summary,
            get_sessions,
            list_categories,
            save_category,
            delete_category,
            list_rules,
            save_rule,
            delete_rule,
            list_ignore_rules,
            save_ignore_rule,
            delete_ignore_rule,
            list_limit_statuses,
            save_limit,
            delete_limit,
            get_focus_state,
            focus_start,
            focus_pause,
            focus_resume,
            focus_reset,
            update_focus_config,
            list_focus_sessions,
            get_settings,
            save_settings,
            export_data,
            log_manual_session,
            test_rule_match,
            clear_all_data,
        ])
        .build(tauri::generate_context!())
        .expect("error while building DestTraky")
        .run(|app, event| {
            // Window close with "minimize to tray" off, or any other exit path besides the tray's
            // Quit item, used to drop the in-memory session (up to one checkpoint interval of data).
            if let RunEvent::Exit = event {
                if let Some(state) = app.try_state::<AppState>() {
                    if !state.quitting.load(Ordering::SeqCst) {
                        flush_on_exit(&state);
                    }
                }
            }
        });
}
