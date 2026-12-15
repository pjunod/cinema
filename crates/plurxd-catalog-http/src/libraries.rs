//! Native catalog library settings and scan trigger wire types.

use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
pub struct LibraryInput {
    pub name: String,
    pub kind: String,
    pub paths: Vec<String>,
    /// Flag a shows library as anime (absolute numbering + AniList).
    #[serde(default)]
    pub anime: bool,
    /// Minutes between automatic scans for a NEW library; absent means
    /// the server default. Ignored on update, which keeps the
    /// library's own schedule (`PUT …/schedule` changes it).
    #[serde(default)]
    pub scan_interval_mins: Option<i64>,
}

/// The automatic schedule for one library, in minutes. `0` turns a job off.
#[derive(Deserialize)]
pub struct ScheduleInput {
    #[serde(default)]
    pub scan_interval_mins: i64,
    #[serde(default)]
    pub refresh_interval_mins: i64,
}

#[derive(Serialize)]
pub struct ScanTriggered {
    pub started: bool,
}

/// A floor rather than a free-for-all: scanning a real library every minute
/// is a NAS denial-of-service with a schedule attached, and the loop only
/// ticks once a minute anyway. 0 (off) stays exactly 0.
const MIN_INTERVAL_MINS: i64 = 15;

pub fn check_interval(label: &str, value: i64) -> Result<(), String> {
    if value < 0 {
        return Err(format!("{label} cannot be negative"));
    }
    if value > 0 && value < MIN_INTERVAL_MINS {
        return Err(format!(
            "{label} must be 0 (off) or at least {MIN_INTERVAL_MINS} minutes"
        ));
    }
    Ok(())
}
