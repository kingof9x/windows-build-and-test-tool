//! A plain-text diary of what the app did, kept for a few days.
//!
//! One file per day in the app's data folder, named like `2026-12-24.log`. It exists so that
//! "something odd happened a couple of days ago" can be looked into afterwards: every
//! download, build step, install, uninstall, cleanup and error is written here with its time.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// How many days of activity are kept, counting today.
pub const DAYS_KEPT: i64 = 3;

static FOLDER: OnceLock<PathBuf> = OnceLock::new();
static WRITING: Mutex<()> = Mutex::new(());

/// A moment on the calendar and clock, in this computer's local time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moment {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
}

impl Moment {
    #[cfg(windows)]
    pub fn now() -> Self {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetLocalTime(time: *mut SystemTime);
        }
        let mut time = SystemTime::default();
        // SAFETY: GetLocalTime only fills in the struct it is given, which matches its layout.
        unsafe { GetLocalTime(&mut time) };
        Self {
            year: time.year.into(),
            month: time.month.into(),
            day: time.day.into(),
            hour: time.hour.into(),
            minute: time.minute.into(),
            second: time.second.into(),
        }
    }

    /// Elsewhere the time is given in UTC.
    #[cfg(not(windows))]
    pub fn now() -> Self {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let (days, rest) = (secs.div_euclid(86400), secs.rem_euclid(86400));
        // Civil date from a day count (Howard Hinnant's algorithm).
        let z = days + 719468;
        let era = z.div_euclid(146097);
        let doe = z.rem_euclid(146097);
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        Self {
            year: yoe + era * 400 + i64::from(month <= 2),
            month,
            day: doy - (153 * mp + 2) / 5 + 1,
            hour: rest / 3600,
            minute: rest % 3600 / 60,
            second: rest % 60,
        }
    }

    fn date(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    fn time(&self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }

    fn day_number(&self) -> i64 {
        day_number(self.year, self.month, self.day)
    }
}

/// Days since 1970-01-01 for a calendar date, so dates can be compared and subtracted.
fn day_number(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// The day a log file covers, from a name like `2026-12-24.log`.
fn day_of_file(name: &str) -> Option<i64> {
    let date = name.strip_suffix(".log")?;
    let mut parts = date.split('-').map(str::parse::<i64>);
    let (year, month, day) = (
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    );
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(day_number(year, month, day))
}

/// The app's log files in a folder, oldest first, each with the day it covers.
fn log_files(folder: &Path) -> Vec<(i64, PathBuf)> {
    let mut files: Vec<(i64, PathBuf)> = fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| {
                    let day = day_of_file(&entry.file_name().to_string_lossy())?;
                    Some((day, entry.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

/// Deletes log files older than the days that are kept. Other files are never touched.
fn prune(folder: &Path, today: &Moment) {
    let oldest_kept = today.day_number() - (DAYS_KEPT - 1);
    for (day, path) in log_files(folder) {
        if day < oldest_kept {
            let _ = fs::remove_file(path);
        }
    }
}

/// Adds one entry to a folder's log for the given moment. Entries with several lines keep
/// their extra lines indented under the first.
fn write_entry(folder: &Path, when: &Moment, text: &str) {
    let _guard = WRITING.lock();
    let path = folder.join(format!("{}.log", when.date()));
    let is_new_day = !path.exists();
    if fs::create_dir_all(folder).is_err() {
        return;
    }
    if is_new_day {
        prune(folder, when);
    }
    let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let mut lines = text.lines();
    let first = lines.next().unwrap_or_default();
    let mut entry = format!("{} {first}\n", when.time());
    for line in lines {
        entry.push_str(&format!("         {line}\n"));
    }
    let _ = file.write_all(entry.as_bytes());
}

/// Everything in a folder's logs, oldest day first, with a heading per day.
fn read_folder(folder: &Path) -> String {
    let mut out = String::new();
    for (_, path) in log_files(folder) {
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        out.push_str(&format!("===== {name} =====\n"));
        out.push_str(&fs::read_to_string(&path).unwrap_or_default());
        out.push('\n');
    }
    out
}

/// Tells the log where to keep its files. Called once when the app starts.
pub fn start(app_data: &Path) {
    let folder = app_data.join("activity");
    prune(&folder, &Moment::now());
    let _ = FOLDER.set(folder);
}

/// Where the log files are kept, once the app has started.
pub fn folder() -> Option<&'static Path> {
    FOLDER.get().map(PathBuf::as_path)
}

/// Writes one entry to today's log. Does nothing before `start` (as in tests).
pub fn note(text: impl AsRef<str>) {
    if let Some(folder) = FOLDER.get() {
        write_entry(folder, &Moment::now(), text.as_ref());
    }
}

/// Notes how something the user asked for ended, and passes the result on unchanged.
pub fn outcome<T>(what: &str, result: Result<T, String>) -> Result<T, String> {
    match &result {
        Ok(_) => note(format!("{what}: done")),
        Err(problem) => note(format!("{what}: FAILED\n{problem}")),
    }
    result
}

/// The whole log, oldest day first.
pub fn read_all() -> String {
    FOLDER.get().map(|f| read_folder(f)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("prtt-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn at(year: i64, month: i64, day: i64) -> Moment {
        Moment {
            year,
            month,
            day,
            hour: 9,
            minute: 5,
            second: 7,
        }
    }

    #[test]
    fn dates_turn_into_day_counts() {
        assert_eq!(day_number(1970, 1, 1), 0);
        assert_eq!(day_number(2000, 3, 1), 11017);
        // Across a year end and a leap day.
        assert_eq!(day_number(2027, 1, 1) - day_number(2026, 12, 31), 1);
        assert_eq!(day_number(2028, 3, 1) - day_number(2028, 2, 28), 2);
        assert_eq!(
            day_of_file("2026-12-24.log"),
            Some(day_number(2026, 12, 24))
        );
        assert_eq!(day_of_file("notes.log"), None);
        assert_eq!(day_of_file("2026-13-01.log"), None);
        assert_eq!(day_of_file("2026-12-24.txt"), None);
    }

    #[test]
    fn entries_are_written_with_their_time_and_read_back_in_order() {
        let dir = TempDir::new("activity-write");
        write_entry(&dir.0, &at(2026, 12, 23), "Build started");
        write_entry(
            &dir.0,
            &at(2026, 12, 24),
            "Install failed\nwinget said no\nexit 1",
        );
        let text = read_folder(&dir.0);
        assert_eq!(
            text,
            "===== 2026-12-23 =====\n09:05:07 Build started\n\n===== 2026-12-24 =====\n09:05:07 Install failed\n         winget said no\n         exit 1\n\n"
        );
    }

    #[test]
    fn only_the_last_three_days_are_kept() {
        let dir = TempDir::new("activity-prune");
        for day in 20..=23 {
            write_entry(&dir.0, &at(2026, 12, day), "something");
        }
        fs::write(dir.0.join("keep-me.txt"), "not a log").unwrap();
        // The first entry of a new day clears out what is now too old.
        write_entry(&dir.0, &at(2026, 12, 24), "today");
        let mut names: Vec<String> = fs::read_dir(&dir.0)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "2026-12-22.log",
                "2026-12-23.log",
                "2026-12-24.log",
                "keep-me.txt"
            ]
        );
        // Over a year end too.
        write_entry(&dir.0, &at(2027, 1, 1), "new year");
        assert!(!dir.0.join("2026-12-24.log").exists());
        assert!(dir.0.join("2027-01-01.log").exists());
    }
}
