//! Rule-based row tints, ported from Pulse's `color_rule` semantics: the first
//! enabled rule that matches an entry wins and tints its whole row.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::entry::Entry;
use crate::index_query::Clock;
use crate::time::{civil_from_days, days_from_civil};

const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;
const MB: u64 = 1_048_576;
const GB: u64 = 1_073_741_824;

/// Which entries a rule applies to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorRuleScope {
    /// Regular files only.
    Files,
    /// Folders and folder links only.
    Folders,
    /// Default: files and folders alike.
    #[default]
    Both,
}

/// Size band, like Pulse's: `1-10mb` is inclusive at both ends, the
/// "greater than" bands are strict, and the mid ranges are open at the low end
/// so a boundary value never falls in two bands at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorRuleSize {
    /// Default: any size.
    #[default]
    Any,
    /// Zero-byte files.
    Empty,
    /// Below 1 MiB (strict).
    Lt1Mb,
    /// 1 to 10 MiB, inclusive at both ends.
    M1To10Mb,
    /// Above 10 MiB, up to and including 100 MiB.
    M10To100Mb,
    /// Above 100 MiB, up to and including 1 GiB.
    M100To1Gb,
    /// Above 10 MiB (strict).
    Gt10Mb,
    /// Above 100 MiB (strict).
    Gt100Mb,
    /// Above 1 GiB (strict).
    Gt1Gb,
}

/// Recency band on the entry's last-write time: either a rolling window
/// relative to "now", or a local-calendar preset that bounds against the local
/// day/week/month/year (the same day-boundary math as the `dm:` search
/// filters).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorRuleDate {
    /// Default: any date.
    #[default]
    Any,
    /// Written within the last 7 days.
    Last7Days,
    /// Written within the last 30 days.
    Last30Days,
    /// Written within the last 90 days.
    Last90Days,
    /// Written within the last hour.
    Last1Hour,
    /// Written within the last 3 hours.
    Last3Hours,
    /// Written within the last 24 hours.
    Last24Hours,
    /// Written on the local calendar day of "now".
    Today,
    /// Written on the local calendar day before "now".
    Yesterday,
    /// Written in the current local week (from Monday).
    ThisWeek,
    /// Written in the current local month.
    ThisMonth,
    /// Written in the current local year.
    ThisYear,
}

fn default_enabled() -> bool {
    true
}

/// One row-tint rule. Empty `name` and `exts` and zero `attrs` are unconstrained.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorRule {
    /// Active unless disabled, like Pulse's rules.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Which entries the rule applies to.
    pub scope: ColorRuleScope,
    /// Name pattern: a case-insensitive substring without `*`/`?`, a whole-name
    /// wildcard with them. Empty = match every name.
    pub name: String,
    /// Semicolon-separated extensions ("jpg;png"; ".jpg" also reads as "jpg"),
    /// case-insensitive. Empty = match every extension.
    pub exts: String,
    /// Size band.
    pub size: ColorRuleSize,
    /// Recency band.
    pub date: ColorRuleDate,
    /// `FILE_ATTRIBUTE_*` mask: the rule matches when at least one of these bits
    /// is set on the entry (OR semantics). Zero = unconstrained.
    pub attrs: u32,
    /// RGB tint, Pulse palette values (e.g. 0x22C55E).
    pub color: u32,
}

impl Default for ColorRule {
    fn default() -> Self {
        Self {
            enabled: true,
            scope: ColorRuleScope::Both,
            name: String::new(),
            exts: String::new(),
            size: ColorRuleSize::Any,
            date: ColorRuleDate::Any,
            attrs: 0,
            color: 0,
        }
    }
}

/// Tint for one entry: master switch off or no enabled matching rule is `None`.
/// Rules are tried in list order; the first hit wins. `clock` supplies the
/// local time and zone the calendar date presets bound against.
pub fn resolve(
    rules: &[ColorRule],
    master_enabled: bool,
    entry: &Entry,
    clock: Clock,
) -> Option<u32> {
    if !master_enabled {
        return None;
    }
    resolve_at(rules, entry, clock)
}

/// [`resolve`] with the clock supplied, so tests can fix "now" and the zone.
pub fn resolve_at(rules: &[ColorRule], entry: &Entry, clock: Clock) -> Option<u32> {
    for rule in rules {
        if !rule.enabled {
            continue;
        }
        if !scope_allows(rule.scope, entry) {
            continue;
        }
        if !rule.name.is_empty() && !name_matches(&rule.name, &entry.name) {
            continue;
        }
        if !rule.exts.is_empty() && !exts_match(&rule.exts, entry) {
            continue;
        }
        // A folder has no size of its own in a listing (it reads as zero), so a size band
        // describes files only: it never matches folders, even under the Both scope.
        if rule.size != ColorRuleSize::Any && entry.is_dir_like() {
            continue;
        }
        if !size_matches(rule.size, entry.size) {
            continue;
        }
        if !date_matches(rule.date, entry.modified, clock) {
            continue;
        }
        if !attrs_match(rule.attrs, entry.attributes) {
            continue;
        }
        return Some(rule.color);
    }
    None
}

/// Folder-or-folder-link, like navigation: [`Entry::is_dir_like`].
pub fn scope_allows(scope: ColorRuleScope, entry: &Entry) -> bool {
    match scope {
        ColorRuleScope::Both => true,
        ColorRuleScope::Files => !entry.is_dir_like(),
        ColorRuleScope::Folders => entry.is_dir_like(),
    }
}

/// Case-insensitive: without `*`/`?` the pattern is a substring of the name
/// (Pulse's KMP branch), with them a whole-name wildcard.
pub fn name_matches(pattern: &str, name: &str) -> bool {
    if pattern.contains('*') || pattern.contains('?') {
        return wildcard_match(pattern, name);
    }
    name.to_lowercase().contains(&pattern.to_lowercase())
}

/// Whole-name `*`/`?` matching, case-insensitive on both sides; `.` and `/` get
/// no special treatment, like Pulse.
pub fn wildcard_match(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().flat_map(|c| c.to_lowercase()).collect();
    let name: Vec<char> = name.chars().flat_map(|c| c.to_lowercase()).collect();
    let mut star: Option<usize> = None;
    let (mut pi, mut si, mut match_at) = (0usize, 0usize, 0usize);
    while si < name.len() {
        if pi < pattern.len() && pattern[pi] == '*' {
            star = Some(pi);
            pi += 1;
            match_at = si;
        } else if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == name[si]) {
            pi += 1;
            si += 1;
        } else if let Some(at) = star {
            pi = at + 1;
            match_at += 1;
            si = match_at;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

/// Semicolon list ("jpg;png", ".jpg" also reads as "jpg"), case-insensitive.
/// The entry's extension is Arke's [`Entry::extension`]: lowercase without the
/// dot, empty for folders and dot-prefixed names.
pub fn exts_match(list: &str, entry: &Entry) -> bool {
    let ext = entry.extension();
    if ext.is_empty() {
        return false;
    }
    list.split(';').any(|item| {
        let item = item.trim().to_lowercase();
        item == ext || item.strip_prefix('.').is_some_and(|it| it == ext)
    })
}

/// Pulse's bands: `1-10mb` is inclusive at both ends, "greater than" is strict,
/// and the mid ranges open at the low end so a boundary value sits in one band.
pub fn size_matches(size: ColorRuleSize, bytes: u64) -> bool {
    match size {
        ColorRuleSize::Any => true,
        ColorRuleSize::Empty => bytes == 0,
        ColorRuleSize::Lt1Mb => bytes < MB,
        ColorRuleSize::M1To10Mb => (MB..=10 * MB).contains(&bytes),
        ColorRuleSize::M10To100Mb => (10 * MB + 1..=100 * MB).contains(&bytes),
        ColorRuleSize::M100To1Gb => (100 * MB + 1..=GB).contains(&bytes),
        ColorRuleSize::Gt10Mb => bytes > 10 * MB,
        ColorRuleSize::Gt100Mb => bytes > 100 * MB,
        ColorRuleSize::Gt1Gb => bytes > GB,
    }
}

/// The entry's last-write time against the recency band. Rolling windows bound
/// against "now"; calendar presets bound against the local day/week/month/year.
/// An unknown time never matches a specific band; a time in the future does.
pub fn date_matches(date: ColorRuleDate, modified: Option<SystemTime>, clock: Clock) -> bool {
    match date {
        ColorRuleDate::Any => return true,
        ColorRuleDate::Last1Hour => return rolling_hours(modified, clock, 1),
        ColorRuleDate::Last3Hours => return rolling_hours(modified, clock, 3),
        ColorRuleDate::Last24Hours => return rolling_hours(modified, clock, 24),
        ColorRuleDate::Last7Days => return rolling_modified(modified, clock, 7),
        ColorRuleDate::Last30Days => return rolling_modified(modified, clock, 30),
        ColorRuleDate::Last90Days => return rolling_modified(modified, clock, 90),
        // The calendar presets fall through to the local-day math below.
        _ => {}
    }
    let Some(secs) = modified_secs(modified) else {
        return false;
    };
    let (lo, hi) = calendar_span(date, clock);
    (lo..hi).contains(&secs)
}

/// The last-write time within a rolling window of `days` before "now". An
/// unknown time, or a "now" so old the cutoff underflows, never matches.
fn rolling_modified(modified: Option<SystemTime>, clock: Clock, days: i64) -> bool {
    let Some(cutoff) = clock.now.checked_sub(days * DAY) else {
        return false;
    };
    let Some(secs) = modified_secs(modified) else {
        return false;
    };
    secs >= cutoff
}

/// The last-write time within a rolling window of `hours` before "now". Like
/// [`rolling_modified`], an unknown time or an underflowing "now" never matches.
fn rolling_hours(modified: Option<SystemTime>, clock: Clock, hours: i64) -> bool {
    let Some(cutoff) = clock.now.checked_sub(hours * HOUR) else {
        return false;
    };
    let Some(secs) = modified_secs(modified) else {
        return false;
    };
    secs >= cutoff
}

/// An [`Option<SystemTime>] as Unix seconds; `None` (or a pre-epoch time) stays
/// `None`.
fn modified_secs(modified: Option<SystemTime>) -> Option<i64> {
    modified
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_secs()).ok())
}

/// The local `[start, end)` in Unix seconds for a calendar preset, mirroring the
/// day math of the `dm:` search filters (same local midnight, week starts
/// Monday).
fn calendar_span(date: ColorRuleDate, clock: Clock) -> (i64, i64) {
    let local_day = (clock.now + clock.utc_offset).div_euclid(DAY);
    // Unix seconds at local midnight of a day.
    let start = |day: i64| day * DAY - clock.utc_offset;
    let (y, m, _) = civil_from_days(local_day);
    match date {
        ColorRuleDate::Today => (start(local_day), start(local_day + 1)),
        ColorRuleDate::Yesterday => (start(local_day - 1), start(local_day)),
        ColorRuleDate::ThisWeek => {
            let monday = local_day - (local_day + 3).rem_euclid(7);
            (start(monday), start(monday + 7))
        }
        ColorRuleDate::ThisMonth => {
            let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
            (
                start(days_from_civil(y, m, 1)),
                start(days_from_civil(ny, nm, 1)),
            )
        }
        ColorRuleDate::ThisYear => (
            start(days_from_civil(y, 1, 1)),
            start(days_from_civil(y + 1, 1, 1)),
        ),
        // The non-calendar variants never reach here (date_matches returns early).
        _ => (i64::MIN, i64::MAX),
    }
}

/// OR semantics: at least one of the mask's bits must be set; a zero mask is
/// unconstrained.
pub fn attrs_match(mask: u32, attributes: u32) -> bool {
    mask == 0 || attributes & mask != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::EntryKind;
    use std::time::Duration;

    fn file(name: &str, size: u64, attrs: u32) -> Entry {
        Entry::new(name, EntryKind::File, size, None, attrs)
    }

    fn folder(name: &str) -> Entry {
        Entry::new(name, EntryKind::Dir, 0, None, 0)
    }

    fn rule() -> ColorRule {
        ColorRule::default()
    }

    #[test]
    fn name_substring_is_case_insensitive() {
        assert!(name_matches("report", "My_REPORT.pdf"));
        assert!(name_matches("报告", "季度报告-final.docx"));
        assert!(!name_matches("xyz", "abc"));
        assert!(name_matches("", "anything"));
    }

    #[test]
    fn wildcards_match_whole_name() {
        assert!(wildcard_match("*final*", "季度报告-final.docx"));
        assert!(wildcard_match("a?c", "abc"));
        assert!(!wildcard_match("a?c", "abbc"));
        assert!(wildcard_match("*.pdf", "x.PDF"));
        assert!(wildcard_match("?", "a"));
        assert!(!wildcard_match("?", ""));
        assert!(wildcard_match("**", "anything"));
        assert!(wildcard_match("a**b", "ab"));
        assert!(wildcard_match("", ""));
        assert!(wildcard_match("*", ""));
        assert!(wildcard_match("x*", "x"));
        // Gaps the backtracker must not bridge.
        assert!(wildcard_match("*a*b", "ab"));
        assert!(wildcard_match("*a*b", "aaab"));
        assert!(!wildcard_match("*a*b", "b"));
        assert!(!wildcard_match("a?b", "ab"));
        assert!(!wildcard_match("*?", ""));
        assert!(!wildcard_match("a*", ""));
    }

    #[test]
    fn exts_split_semicolons_and_dot_variants() {
        let f = file("Screenshot_11-28.png", 1, 0);
        assert!(exts_match("jpg;png", &f));
        assert!(exts_match("jpg; PNG", &f));
        assert!(exts_match(".png", &f));
        assert!(exts_match("PNG", &f));
        assert!(!exts_match("jpg", &f));
        assert!(!exts_match("", &f));
    }

    #[test]
    fn exts_match_is_unicode_case_insensitive() {
        let f = file("Foto.Ä", 1, 0);
        assert_eq!(f.extension(), "ä");
        assert!(exts_match("Ä", &f), "uppercase in the list matches");
        assert!(exts_match("ä", &f));
        assert!(!exts_match("a", &f));
    }

    #[test]
    fn dotfiles_and_folders_have_no_extension() {
        assert!(!exts_match("gitignore", &file(".gitignore", 1, 0)));
        assert!(!exts_match("txt", &file("file.", 1, 0)));
        assert!(!exts_match("txt", &folder("docs")));
    }

    #[test]
    fn exts_dot_variants_are_punchy() {
        let f = file("a.jpg", 1, 0);
        // A trailing dot is not the ".jpg" spelling, and a double leading dot
        // still leaves one dot (Pulse strips exactly one).
        assert!(!exts_match("jpg.", &f));
        assert!(!exts_match("..jpg", &f));
        // Extra separators and whitespace are harmless.
        assert!(exts_match("jpg;;", &f));
        assert!(exts_match(" jpg ", &f));
    }

    #[test]
    fn size_bands_match_pulse_boundaries() {
        assert!(size_matches(ColorRuleSize::Empty, 0));
        assert!(!size_matches(ColorRuleSize::Empty, 1));
        assert!(size_matches(ColorRuleSize::Lt1Mb, MB - 1));
        assert!(!size_matches(ColorRuleSize::Lt1Mb, MB));
        assert!(size_matches(ColorRuleSize::M1To10Mb, MB));
        assert!(size_matches(ColorRuleSize::M1To10Mb, 10 * MB));
        assert!(!size_matches(ColorRuleSize::M1To10Mb, 10 * MB + 1));
        // The mid ranges open at the low end, so a boundary value sits in one band.
        assert!(size_matches(ColorRuleSize::M10To100Mb, 10 * MB + 1));
        assert!(size_matches(ColorRuleSize::M10To100Mb, 100 * MB));
        assert!(!size_matches(ColorRuleSize::M10To100Mb, 10 * MB));
        assert!(size_matches(ColorRuleSize::M100To1Gb, 100 * MB + 1));
        assert!(size_matches(ColorRuleSize::M100To1Gb, GB));
        assert!(!size_matches(ColorRuleSize::M100To1Gb, 100 * MB));
        assert!(!size_matches(ColorRuleSize::Gt10Mb, 10 * MB));
        assert!(size_matches(ColorRuleSize::Gt10Mb, 10 * MB + 1));
        assert!(size_matches(ColorRuleSize::Gt100Mb, 100 * MB + 1));
        assert!(!size_matches(ColorRuleSize::Gt100Mb, 100 * MB));
        assert!(size_matches(ColorRuleSize::Gt1Gb, GB + 1));
        assert!(!size_matches(ColorRuleSize::Gt1Gb, GB));
        assert!(size_matches(ColorRuleSize::Any, 12345));
    }

    #[test]
    fn rolling_bands_include_the_future_but_not_unknown() {
        let clock = Clock {
            now: 1_000_000_000,
            utc_offset: 0,
        };
        // Last-write time `d` days relative to "now" (negative `d` = the future).
        let days_ago = |d: i64| {
            let secs = 1_000_000_000 - d * DAY;
            Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs as u64))
        };
        let hours_ago = |h: i64| {
            let secs = 1_000_000_000 - h * HOUR;
            Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs as u64))
        };
        assert!(date_matches(ColorRuleDate::Last7Days, days_ago(3), clock));
        assert!(!date_matches(ColorRuleDate::Last7Days, days_ago(8), clock));
        assert!(date_matches(ColorRuleDate::Last7Days, days_ago(-2), clock));
        assert!(!date_matches(ColorRuleDate::Last7Days, None, clock));
        assert!(date_matches(ColorRuleDate::Any, None, clock));
        assert!(date_matches(ColorRuleDate::Last90Days, days_ago(89), clock));
        // Exactly N days old still counts; a "now" so old the cutoff underflows does not.
        assert!(date_matches(ColorRuleDate::Last7Days, days_ago(7), clock));
        assert!(!date_matches(
            ColorRuleDate::Last7Days,
            Some(SystemTime::UNIX_EPOCH),
            Clock {
                now: i64::MIN,
                utc_offset: 0
            }
        ));
        // Hour-level rolling windows.
        assert!(date_matches(ColorRuleDate::Last1Hour, hours_ago(0), clock));
        assert!(!date_matches(ColorRuleDate::Last1Hour, hours_ago(2), clock));
        assert!(date_matches(ColorRuleDate::Last3Hours, hours_ago(2), clock));
        assert!(!date_matches(ColorRuleDate::Last3Hours, hours_ago(4), clock));
        assert!(date_matches(ColorRuleDate::Last24Hours, hours_ago(23), clock));
        assert!(!date_matches(ColorRuleDate::Last24Hours, hours_ago(25), clock));
        assert!(date_matches(ColorRuleDate::Last24Hours, hours_ago(-1), clock));
        assert!(!date_matches(ColorRuleDate::Last1Hour, None, clock));
    }

    #[test]
    fn calendar_presets_bound_to_the_local_day() {
        // 2026-11-08 is a Sunday; same fixed clock as the `dm:` search tests.
        const OFFSET: i64 = 8 * 3600;
        // Unix seconds of local (y, m, d) at `h` o'clock.
        let t = |y: i64, m: i64, d: i64, h: i64| days_from_civil(y, m, d) * DAY - OFFSET + h * 3600;
        let clock = Clock {
            now: t(2026, 11, 8, 20),
            utc_offset: OFFSET,
        };
        let at = |y: i64, m: i64, d: i64, h: i64| {
            Some(SystemTime::UNIX_EPOCH + Duration::from_secs(t(y, m, d, h) as u64))
        };
        assert!(date_matches(
            ColorRuleDate::Today,
            at(2026, 11, 8, 10),
            clock
        ));
        assert!(!date_matches(
            ColorRuleDate::Today,
            at(2026, 11, 9, 0),
            clock
        ));
        assert!(date_matches(
            ColorRuleDate::Yesterday,
            at(2026, 11, 7, 10),
            clock
        ));
        assert!(!date_matches(
            ColorRuleDate::Yesterday,
            at(2026, 11, 8, 0),
            clock
        ));
        // The week runs Monday 2026-11-02 .. Sunday 2026-11-08.
        assert!(date_matches(
            ColorRuleDate::ThisWeek,
            at(2026, 11, 2, 0),
            clock
        ));
        assert!(date_matches(
            ColorRuleDate::ThisWeek,
            at(2026, 11, 8, 23),
            clock
        ));
        assert!(!date_matches(
            ColorRuleDate::ThisWeek,
            at(2026, 11, 1, 23),
            clock
        ));
        assert!(!date_matches(
            ColorRuleDate::ThisWeek,
            at(2026, 11, 9, 0),
            clock
        ));
        assert!(date_matches(
            ColorRuleDate::ThisMonth,
            at(2026, 11, 1, 0),
            clock
        ));
        assert!(date_matches(
            ColorRuleDate::ThisMonth,
            at(2026, 11, 30, 23),
            clock
        ));
        assert!(!date_matches(
            ColorRuleDate::ThisMonth,
            at(2026, 12, 1, 0),
            clock
        ));
        assert!(date_matches(
            ColorRuleDate::ThisYear,
            at(2026, 1, 1, 0),
            clock
        ));
        assert!(date_matches(
            ColorRuleDate::ThisYear,
            at(2026, 12, 31, 23),
            clock
        ));
        assert!(!date_matches(
            ColorRuleDate::ThisYear,
            at(2027, 1, 1, 0),
            clock
        ));
        // An unknown time never matches a calendar preset.
        assert!(!date_matches(ColorRuleDate::Today, None, clock));
    }

    #[test]
    fn attrs_are_or_semantics() {
        assert!(attrs_match(0, 0));
        assert!(attrs_match(0x2, 0x2 | 0x4));
        assert!(!attrs_match(0x20 | 0x4000, 0x2 | 0x4));
        assert!(attrs_match(0x2 | 0x20, 0x2 | 0x4));
    }

    #[test]
    fn scope_covers_files_and_folders() {
        let f = file("a.txt", 1, 0);
        let d = folder("docs");
        assert!(scope_allows(ColorRuleScope::Both, &f));
        assert!(scope_allows(ColorRuleScope::Both, &d));
        assert!(scope_allows(ColorRuleScope::Files, &f));
        assert!(!scope_allows(ColorRuleScope::Files, &d));
        assert!(!scope_allows(ColorRuleScope::Folders, &f));
        assert!(scope_allows(ColorRuleScope::Folders, &d));
        let link = Entry::new("lnk", EntryKind::Link { is_dir: true }, 0, None, 0);
        assert!(scope_allows(ColorRuleScope::Folders, &link));
        // A link to a file is a file, not a folder.
        let file_link = Entry::new("lnk", EntryKind::Link { is_dir: false }, 0, None, 0);
        assert!(scope_allows(ColorRuleScope::Files, &file_link));
        assert!(!scope_allows(ColorRuleScope::Folders, &file_link));
    }

    #[test]
    fn a_size_band_never_matches_a_folder() {
        let mut sized = rule();
        sized.size = ColorRuleSize::Empty;
        sized.scope = ColorRuleScope::Both;
        let d = folder("empty-looking");
        assert_eq!(resolve_at(&[sized.clone()], &d, Clock::default()), None);
        // Files still match, and an unsized rule still covers folders.
        let f = file("zero.txt", 0, 0);
        assert_eq!(resolve_at(&[sized.clone()], &f, Clock::default()), Some(sized.color));
        let mut any = rule();
        any.color = 0x123456;
        assert_eq!(resolve_at(&[any], &d, Clock::default()), Some(0x123456));
    }

    #[test]
    fn first_matching_enabled_rule_wins() {
        let f = file("report_final.pdf", 2 * MB, 0);
        let mut wide = rule();
        wide.color = 0xaabbcc;
        let mut narrow = rule();
        narrow.name = "report".into();
        narrow.color = 0x112233;
        assert_eq!(
            resolve_at(&[wide.clone(), narrow.clone()], &f, Clock::default()),
            Some(0xaabbcc)
        );
        assert_eq!(
            resolve_at(&[narrow, wide], &f, Clock::default()),
            Some(0x112233)
        );
    }

    #[test]
    fn master_switch_off_never_tints() {
        let r = rule();
        assert_eq!(
            resolve(&[r], false, &file("a", 1, 0), Clock::default()),
            None
        );
    }

    #[test]
    fn disabled_rules_are_skipped() {
        let mut r = rule();
        r.enabled = false;
        assert_eq!(
            resolve(&[r], true, &file("a", 1, 0), Clock::default()),
            None
        );
    }

    #[test]
    fn empty_rules_never_tint() {
        assert_eq!(resolve(&[], true, &file("a", 1, 0), Clock::default()), None);
    }

    #[test]
    fn attrs_match_end_to_end() {
        let hidden = file("a", 1, 0x2);
        let mut r = rule();
        r.attrs = 0x2;
        r.color = 0xff0000;
        assert_eq!(
            resolve_at(&[r.clone()], &hidden, Clock::default()),
            Some(0xff0000)
        );
        assert_eq!(resolve_at(&[r], &file("b", 1, 0x1), Clock::default()), None);
    }

    #[test]
    fn rule_json_round_trips_with_defaults() {
        let r = ColorRule::default();
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("\"scope\":\"both\""));
        assert!(json.contains("\"size\":\"any\""));
        assert!(json.contains("\"date\":\"any\""));
        assert_eq!(serde_json::from_str::<ColorRule>(&json).unwrap(), r);
        // Old settings without the field: every field defaults, enabled stays on.
        let d = serde_json::from_str::<ColorRule>("{}").unwrap();
        assert_eq!(d, ColorRule::default());
        assert!(d.enabled);
        // Unknown fields are ignored, and a bad enum value is rejected.
        let u = serde_json::from_str::<ColorRule>(r#"{"scope":"both","bogus":1}"#).unwrap();
        assert_eq!(u, ColorRule::default());
        assert!(serde_json::from_str::<ColorRule>(r#"{"scope":"nope"}"#).is_err());
        // New calendar/size variants serialize in snake_case and round-trip.
        let s = ColorRule {
            date: ColorRuleDate::ThisWeek,
            size: ColorRuleSize::M10To100Mb,
            ..ColorRule::default()
        };
        let j = serde_json::to_string(&s).unwrap();
        assert!(j.contains("\"date\":\"this_week\""));
        assert!(j.contains("\"size\":\"m10_to100_mb\""));
        assert_eq!(serde_json::from_str::<ColorRule>(&j).unwrap(), s);
    }
}
