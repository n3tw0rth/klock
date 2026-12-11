use crate::clocks::{build_clock, TimeEntry};
use crate::config::models::{AppConfig, PendingStore};
use crate::error::{KlockError, Result};
use crate::utils::time::parse_optional_hhmm;

#[derive(Debug, Clone, Default)]
pub struct PendingPatch {
    pub hours: Option<f32>,
    pub start: Option<String>,
    pub end: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Default)]
pub struct PushReport {
    pub fully: usize,
    pub partial: usize,
    pub errors: Vec<(u32, String)>,
}

pub fn apply_patch(store: &mut PendingStore, idx: u32, patch: PendingPatch) -> Result<()> {
    let entry = store
        .entries
        .iter_mut()
        .find(|e| e.idx == idx)
        .ok_or_else(|| KlockError::NotFound(format!("Pending entry #{idx} not found")))?;

    if !entry.pushed_clock_ids.is_empty() {
        return Err(KlockError::ConfigError(format!(
            "Pending #{idx} has already been partially pushed to {}. Remove it or finish the push instead of editing.",
            entry.pushed_clock_ids.join(", ")
        )));
    }

    // Validate everything before changing the entry, so a bad field leaves it untouched.
    let start = patch
        .start
        .as_deref()
        .map(parse_optional_hhmm)
        .transpose()?;
    let end = patch.end.as_deref().map(parse_optional_hhmm).transpose()?;

    if let Some(h) = patch.hours {
        entry.hours = h;
    }
    if let Some(s) = start {
        entry.start_time = s;
    }
    if let Some(e) = end {
        entry.end_time = e;
    }
    if let Some(d) = patch.description {
        entry.description = d;
    }
    Ok(())
}

pub fn remove(store: &mut PendingStore, idx: u32) -> Result<()> {
    let before = store.entries.len();
    store.entries.retain(|e| e.idx != idx);
    if store.entries.len() == before {
        return Err(KlockError::NotFound(format!(
            "Pending entry #{idx} not found"
        )));
    }
    Ok(())
}

pub async fn push_all(cfg: &AppConfig, store: &mut PendingStore) -> PushReport {
    let next_idx = store.next_idx;
    let entries = std::mem::take(&mut store.entries);
    let mut remaining = Vec::new();
    let mut report = PushReport::default();

    for mut entry in entries.into_iter() {
        let to_push: Vec<String> = entry
            .clock_ids
            .iter()
            .filter(|cid| !entry.pushed_clock_ids.contains(cid))
            .cloned()
            .collect();

        if to_push.is_empty() {
            report.fully += 1;
            continue;
        }

        for clock_id in &to_push {
            let Some(clock_cfg) = cfg.clocks.iter().find(|c| &c.id == clock_id) else {
                report
                    .errors
                    .push((entry.idx, format!("clock '{clock_id}' missing from config")));
                continue;
            };
            let clock = match build_clock(clock_cfg) {
                Ok(c) => c,
                Err(e) => {
                    report
                        .errors
                        .push((entry.idx, format!("clock '{clock_id}' init failed: {e}")));
                    continue;
                }
            };
            let time_entry = TimeEntry {
                task_id: entry.task_id.clone(),
                issue_key: entry.task_key.clone(),
                project_name: Some(entry.platform_project_name.clone()),
                hours: entry.hours,
                description: entry.description.clone(),
                date: entry.date,
                start_time: entry.start_time.clone(),
                end_time: entry.end_time.clone(),
            };
            match clock.log_time(&time_entry).await {
                Ok(()) => entry.pushed_clock_ids.push(clock_id.clone()),
                Err(e) => report
                    .errors
                    .push((entry.idx, format!("'{clock_id}' failed: {e}"))),
            }
        }

        if entry.pushed_clock_ids.len() == entry.clock_ids.len() {
            report.fully += 1;
        } else {
            report.partial += 1;
            remaining.push(entry);
        }
    }

    store.next_idx = next_idx;
    store.entries = remaining;
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::models::PendingEntry;
    use chrono::NaiveDate;

    fn store_with_entry() -> PendingStore {
        PendingStore {
            next_idx: 2,
            entries: vec![PendingEntry {
                idx: 1,
                clock_ids: vec!["jira".into()],
                pushed_clock_ids: Vec::new(),
                clock_id: None,
                project_code: "JP".into(),
                platform_project_name: "Project".into(),
                task_id: "10001".into(),
                task_key: Some("JP-1".into()),
                task_title: "Task".into(),
                description: "Task".into(),
                date: NaiveDate::from_ymd_opt(2026, 12, 8).unwrap(),
                start_time: Some("0900".into()),
                end_time: Some("1000".into()),
                hours: 1.0,
            }],
        }
    }

    fn patch(start: Option<&str>, end: Option<&str>) -> PendingPatch {
        PendingPatch {
            start: start.map(String::from),
            end: end.map(String::from),
            ..Default::default()
        }
    }

    #[test]
    fn patch_expands_now() {
        let mut store = store_with_entry();
        apply_patch(&mut store, 1, patch(None, Some("now"))).unwrap();
        let end = store.entries[0].end_time.clone().unwrap();
        assert_eq!(end.len(), 4);
        assert!(end.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn patch_empty_clears() {
        let mut store = store_with_entry();
        apply_patch(&mut store, 1, patch(Some(""), None)).unwrap();
        assert_eq!(store.entries[0].start_time, None);
    }

    #[test]
    fn patch_invalid_leaves_entry_untouched() {
        let mut store = store_with_entry();
        let mut p = patch(Some("0930"), Some("2500"));
        p.hours = Some(5.0);
        assert!(apply_patch(&mut store, 1, p).is_err());
        let e = &store.entries[0];
        assert_eq!(e.start_time.as_deref(), Some("0900"));
        assert_eq!(e.end_time.as_deref(), Some("1000"));
        assert_eq!(e.hours, 1.0);
    }
}
