//! Every UI label, in Uzbek (2026 alphabet) and English. Each key is a function that returns
//! the text in the language chosen in Settings, so a redraw is enough to switch.

#[cfg(test)]
use std::cell::Cell;
#[cfg(not(test))]
use std::sync::atomic::{AtomicU8, Ordering};

use crate::settings::Language;

// Process-wide in the app; per thread under test, so parallel tests that switch the
// language never see each other's choice.
#[cfg(not(test))]
static LANGUAGE: AtomicU8 = AtomicU8::new(0);
#[cfg(test)]
thread_local! {
    static LANGUAGE: Cell<u8> = const { Cell::new(0) };
}

/// Called by `settings::init` and `settings::update`; every later text follows it.
pub fn set_language(language: Language) {
    let code = match language {
        Language::English => 0,
        Language::Uzbek => 1,
    };
    #[cfg(not(test))]
    LANGUAGE.store(code, Ordering::Relaxed);
    #[cfg(test)]
    LANGUAGE.with(|l| l.set(code));
}

pub fn language() -> Language {
    #[cfg(not(test))]
    let code = LANGUAGE.load(Ordering::Relaxed);
    #[cfg(test)]
    let code = LANGUAGE.with(Cell::get);
    match code {
        1 => Language::Uzbek,
        _ => Language::English,
    }
}

fn pick<T>(uz: T, en: T) -> T {
    match language() {
        Language::Uzbek => uz,
        Language::English => en,
    }
}

/// Each key becomes a function that returns its text in the chosen language.
macro_rules! texts {
    (
        follow { $( $(#[$doc:meta])* $name:ident => $uz:expr, $en:expr; )* }
    ) => {
        /// The Uzbek side of every key.
        pub mod uz {
            $( pub const $name: &str = $uz; )*
        }

        /// The English side of every key.
        pub mod en {
            $( pub const $name: &str = $en; )*
        }

        $(
            $(#[$doc])*
            #[allow(non_snake_case)]
            #[inline]
            pub fn $name() -> &'static str {
                pick(uz::$name, en::$name)
            }
        )*

        /// Every key with its Uzbek and English text.
        #[cfg(test)]
        pub(crate) const PAIRS: &[(&str, &str, &str)] = &[
            $( (stringify!($name), uz::$name, en::$name), )*
        ];
    };
}

texts! {
follow {
    FOLDER_MAC => "Mac", "Mac";
    OVERVIEW => "Umumiy holat", "Overview";
    SEC_RUNNING => "Işlayapti", "Running";
    SEC_WAITING => "Navbatda", "Queued";
    SEC_OUTSIDE => "Navbatdan taşqari", "Outside the queue";
    SEC_RECENT => "Yaqinda tugagan", "Recently finished";
    /// Mac overview groups: what needs a look, and what runs or waits.
    SEC_ATTENTION => "Eʼtibor kerak", "Needs attention";
    SEC_QUEUE => "Navbat", "Queue";
    SEC_CHARTS => "Grafiklar", "Charts";
    PALETTE_GO => "Ötiş", "Go to";
    SETTINGS => "Sozlamalar", "Settings";
    SETTINGS_MENU => "Sozlamalar…", "Settings…";
    SETTINGS_DETAIL => "Köriniş, til, bildirişnomalar", "Appearance, language, notifications";
    SET_LOOK => "Köriniş", "Appearance";
    SET_LANGUAGE => "Til", "Language";
    SET_ALERTS => "Bildirişnomalar", "Notifications";
    SET_THEME => "Tema", "Theme";
    SET_THEME_HINT => "Ranglar töplami", "Color set";
    SET_MODE => "Rejim", "Mode";
    SET_MODE_LIGHT => "Yoruğ", "Light";
    SET_MODE_DARK => "Qoronği", "Dark";
    SET_MODE_SYSTEM => "Tizimdagidek", "Match system";
    SET_GLASS => "Şişa", "Glass";
    SET_GLASS_HINT => "Oyna orqasidagi iş stoli qançalik körinsin",
        "How much of the desktop shows through the window";
    SET_SIDEBAR => "Sidebar", "Sidebar";
    SET_SIDEBAR_START => "Oçilganda", "On open";
    SET_SIDEBAR_WIDE => "Keng", "Wide";
    SET_SIDEBAR_RAIL => "Yiğilgan", "Collapsed";
    SET_LANGUAGE_APP => "Ilova tili", "App language";
    /// Each language is named in itself, whichever language is on.
    SET_LANGUAGE_UZ => "Özbek", "Özbek";
    SET_LANGUAGE_EN => "English", "English";
    SET_ALERT_JOBS => "Iş qotib qoldi yoki uzoq kutyapti", "A job stalls or waits a long time";
    SET_ALERT_JOBS_HINT => "Navbatdagi işlar haqida", "About jobs in the queue";
    PALETTE_DO => "Buyruqlar", "Commands";
    PALETTE_THEMES => "Mavzu", "Themes";
    PALETTE_MOVE => "tanlaş", "select";
    PALETTE_RUN => "bajariş", "run";
    PALETTE_CLOSE => "yopiş", "close";
    ATTENTION_EMPTY => "Hozir hammasi joyida", "All good right now";
    ETA_LEFT => "~{time} qoldi", "~{time} left";
    ETA_LATE => "odatdagidan uzoq", "longer than usual";
    ETA_START => "~{time} dan keyin", "starts in ~{time}";
    ETA_DETAIL => "{ran} / ~{typical}, {pct}%", "{ran} / ~{typical}, {pct}%";
    QUEUE_EMPTY => "Navbat böş", "The queue is empty";
    RECENT_EMPTY => "Hali tugagan iş yöq", "No finished jobs yet";
    CHARTS_SUB => "Xotira, swapʼdan öqiş, CPU va load", "Memory, swap reads, CPU and load";
    STOP => "Töxtatiş", "Stop";
    ALLOW => "Ruxsat beriş", "Allow";
    RESUME => "Davom ettiriş", "Resume";
    FROZEN => "muzlatilgan", "frozen";
    STALLED => "qotib qoldi",
        "Stalled";
    STALLED_FOR => "{state}, {n} daq",
        "{state}: no progress for {n} min";
    FLAGGED => "belgilangan", "flagged";
    FREEZE_ON => "Muzlatiş: yoqiq", "Freeze: on";
    FREEZE_OFF => "Muzlatiş: öçiq", "Freeze: off";
    BREATHERD_DOWN => "breatherd javob bermayapti", "breatherd is not responding";
    OPEN_BREATHER => "Breatherʼni oçiş", "Open Breather";
    QUIT => "Çiqiş", "Quit";
    CONFIRM_STOP => "Işlayotgan işni töxtataymi?", "Stop the running job?";
    CONFIRM_FREEZE => "Muzlatişni yoqaymi?", "Turn on freeze?";
    ZONE_GREEN => "Yaşil zona", "Green zone";
    ZONE_YELLOW => "Sariq zona", "Yellow zone";
    ZONE_RED => "Qizil zona", "Red zone";
    NO_MODULES => "Modul ulanmagan", "No modules connected";
    UNIT_MIN => "daq", "min";
    UNIT_HOUR => "soat", "h";
    ORIGIN_CLAUDE => "Claude", "Claude";
    ORIGIN_EDITOR => "Muharrir", "Editor";
    ORIGIN_GIT_HOOK => "Git hook", "Git hook";
    ORIGIN_TERMINAL => "Terminal", "Terminal";
    ORIGIN_OTHER => "Boşqa", "Other";
    CONFIRM => "Tasdiqlaş", "Confirm";
    CANCEL => "Bekor qiliş", "Cancel";
    FREEZE => "Avto-muzlatiş", "Auto-freeze";
    FREEZE_HINT => "qizil zonada oğir işlar pauza qilinadi", "heavy jobs pause in the red zone";
    FROZEN_COUNT => "ta muzlatilgan", "frozen";
    AGO => "oldin", "ago";
    PRESSURE => "bosim", "pressure";
    PRESSURE_NORMAL => "normal", "normal";
    PRESSURE_WARN => "ogohlantiriş", "warning";
    PRESSURE_CRITICAL => "kritik", "critical";
    ZONE_NOTE_YELLOW => "yangi oğir işlar navbatda kutadi", "new heavy jobs wait in the queue";
    ZONE_NOTE_RED => "yangi işlar navbatda kutadi", "new jobs wait in the queue";
    CHART_MEMORY => "Xotira", "Memory";
    CHART_SWAPIN => "Swapʼdan öqiş",
        "Swap reads";
    IN_SWAP => "swapʼda", "in swap";
    REASON_CRITICAL => "macOS xotira bosimi kritik", "macOS memory pressure is critical";
    REASON_SWAPINS => "swapʼdan köp öqilyapti",
        "reading a lot from swap";
    REASON_AVAILABLE_RED => "1.5 GBʼdan kam böş",
        "under 1.5 GB free";
    REASON_AVAILABLE_YELLOW => "3 GBʼdan kam böş",
        "under 3 GB free";
    CHART_CPU => "CPU", "CPU";
    CHART_LOAD => "Load, 1 daq", "Load, 1 min";
    AXIS_NOW => "hozir", "now";
    RULE_YELLOW => "sariq", "yellow";
    RULE_RED => "qizil", "red";
    CPU_P => "P", "P";
    CPU_E => "E", "E";
    TIMES => "marta",
        "runs";
    LAST => "oxirgisi", "last";
    FAILED => "xato",
        "exit";
    D_COMMAND => "Komanda", "Command";
    D_FOLDER => "Papka", "Folder";
    D_ORIGIN => "Manba", "Source";
    D_SESSION => "Sessiya", "Session";
    D_QUEUE_ID => "Navbat raqami",
        "Queue ID";
    D_STARTED => "Boşlandi", "Started";
    D_STALL_REASON => "Sabab", "Reason";
    D_STALL_QUIET => "Jim",
        "Quiet for";
    D_WAITED => "Kutdi", "Waited";
    D_RAN => "Işladi",
        "Ran for";
    D_PEAK_P90 => "Eng yuqori xotira, p90", "Peak memory, p90";
    D_DURATION_P50 => "Davomiyligi, p50", "Duration, p50";
    D_LAST_RUNS => "Oxirgi yurgizilişlar", "Recent runs";
    D_NO_RUNS => "Tarix yöq", "No history";
    PALETTE_HINT => "Komanda, papka yoki qator", "Command, folder or row";
    PALETTE_EMPTY => "Heç narsa topilmadi", "Nothing found";
    /// A ⌘K entry per theme; `{name}` is the theme's own name.
    THEME_ENTRY => "Tema: {name}", "Theme: {name}";
    /// Theme names, each theme file points at its pair.
    THEME_GRAFIT => "Grafit va laym", "Graphite and lime";
    THEME_KOBALT => "Kobalt", "Cobalt";
    THEME_MONO => "Mono va apelsin", "Mono and orange";
    THEME_PASTEL => "Pastel", "Pastel";
    THEME_TEAL => "Teal va tungi kök", "Teal and night blue";
    THEME_TERRAKOTA => "Terrakota", "Terracotta";
    FREEZE_CMD_ON => "Muzlatişni yoqiş",
        "Turn freeze on";
    FREEZE_CMD_OFF => "Muzlatişni öçiriş",
        "Turn freeze off";
    MORE_JOBS => "yana", "more";
    ALIAS_STOP => "stop", "stop";
    ALIAS_ALLOW => "allow", "allow";
    ALIAS_FREEZE => "freeze", "freeze";
    NOTE_RED_TITLE => "Mac qizil zonada", "Mac is in the red zone";
    NOTE_RED_BODY => "Xotira tanqis: yangi işlar navbatda kutadi",
        "Memory is low: new jobs wait in the queue";
    NOTE_WAIT_TITLE => "Iş uzoq kutyapti",
        "A job has been waiting a long time";
    NOTE_WAIT_BODY => "{kind}: 10 daqiqadan köp navbatda",
        "{kind}: queued for more than 10 minutes";
    NOTE_STALL_TITLE => "Iş qotib qoldi",
        "A job has stalled";
    NOTE_STALL_BODY => "{kind}: {reason}", "{kind}: {reason}";
    NOTE_DISK_LOW_TITLE => "Diskda joy kam", "Low disk space";
    NOTE_DISK_BODY => "Böş joy 20 GB dan kam qoldi",
        "Free space dropped below 20 GB";

    // ---- Disk -----------------------------------------------------------------

    FOLDER_DISK => "Disk", "Disk";
    SEC_DECIDE => "Qaror kerak",
        "Needs your decision";
    SEC_CACHES => "Keşlar", "Caches";
    DECIDE_EMPTY => "Qaror kerak narsa yöq", "Nothing needs a decision";
    CACHES_EMPTY => "Keş yöq", "No caches";
    SEC_HISTORY => "Tozalaş tarixi", "Cleanup history";
    FREE => "böş", "free";
    FREE_OF => "böş, {total} dan", "free of {total}";
    NEXT_CLEAN =>
        "Keyingi avtomatik tozalaş: soat 13:00 da yoki böş joy 30 GB dan kam bölganda",
        "Next automatic cleanup: at 13:00, or when free space drops below 30 GB";
    AUTO_OFF => "Avtomatik tozalaş: öçiq", "Automatic cleanup: off";
    CLEAN_NOW => "Hozir tozalaş", "Clean now";
    /// Until the user has reviewed a dry run, the clean button runs one instead.
    REVIEW_RUN => "Körib çiqiş",
        "Dry run first";
    REVIEW_STARTED => "Sinov boşlandi: heç narsa öçirilmaydi",
        "Dry run started: nothing will be deleted";
    CONFIRM_CLEAN =>
        "Tozalaymi? Merge bölgan agent worktreeʼlari arxivlanib öçiriladi, keşlar tozalanadi.",
        "Clean up? Merged agent worktrees are archived and deleted, caches are cleared.";
    NO_REPORT => "Hisobot hali yöq: birinçi skan ketyapti yoki hali boşlanmagan",
        "No report yet: the first scan is running or has not started";
    WOULD_REMOVE_TITLE => "Tozalaş öçiradigan worktreeʼlar",
        "Worktrees a cleanup would remove";
    WOULD_REMOVE_NOTE => "oxirgi sinov natijasi, hali heç narsa öçirilmagan",
        "latest dry run, nothing deleted yet";
    HELD_TITLE => "Qoldirilgan, tozalaş tegmaydi",
        "Kept, cleanup leaves these alone";
    HELD_SUB => "qölda qoldirilgan", "kept by hand";
    REST_NOTE => "Qolgan ~{rest} tizim, ilovalar va hujjatlar.",
        "The remaining ~{rest} is system, apps and documents.";
    WORKTREE_NOTE =>
        "Worktreeʼlar hajmi taxminiy: ularning node_modules qismi pnpm store bilan bir joyni ulaşadi.",
        "Worktree sizes are approximate: their node_modules share space with the pnpm store.";
    HISTORY_TITLE => "Oxirgi 7 kunda boşagan joy", "Space freed in the last 7 days";
    HISTORY_NOTE => "ölçangan, taxmin emas", "measured, not estimated";
    HISTORY_EMPTY => "Bu hafta hali heç narsa tozalanmadi",
        "Nothing cleaned this week yet";
    UNMEASURED => "ölçanmadi", "not measured";
    ABOUT => "taxminan", "approx.";
    MORE_ITEMS => "+{n} ta yana", "+{n} more";
    MORE_TOTAL => "jami {size}, taxminan", "about {size} in total";
    MORE_PAGE => "Qaror kutayotgan boşqa worktreeʼlar", "Other worktrees waiting for a decision";
    DAYS => "kun", "days";
    UNTOUCHED => "tegilmagan", "untouched";
    WORKTREE => "worktree", "worktree";
    DELETE => "Öçiriş, maʼlumot va fayllar saqlanadi",
        "Delete with backup";
    LIGHTEN => "Yengillatiş", "Lighten";
    KEEP => "Qoldiriş", "Keep";
    CONFIRM_DELETE =>
        "Öçiraymi? Avval qisqa maʼlumot, mahalliy fayllar va bundle saqlanadi.",
        "Delete it? A short summary, local files and a bundle are saved first.";
    ARCHIVE_NOTE =>
        "Öçirişda qisqa maʼlumot, mahalliy fayllar nusxasi va merge bölmagan commitʼlar bundleʼi ~/.breather/storage/archive papkasiga saqlanadi.",
        "On delete, a short summary, a copy of the local files and a bundle of unmerged commits are saved to ~/.breather/storage/archive.";
    F_SIZE => "Hajmi", "Size";
    F_UNTOUCHED => "Tegilmagan", "Untouched";
    F_COMMITS => "Commitʼlar", "Commits";
    F_LOCAL => "Mahalliy fayllar", "Local files";
    F_BRANCH => "Branch", "Branch";
    F_PATH => "Joylaşuvi", "Location";
    COMMITS_UNKNOWN => "nomaʼlum", "unknown";
    F_HIDDEN => "Yaşirin özgarişlar", "Hidden changes";
    HIDDEN_VALUE => "{n} ta fayl, git status körsatmaydi",
        "{n} file{s} not shown by git status";
    F_SUBMODULES => "Submoduleʼlar", "Submodules";
    SUBMODULES_VALUE => "{n} ta, tarixi worktree içida",
        "{n}, history stored inside the worktree";
    SHOW_LESS => "Kamroq körsatiş", "Show less";
    COMMITS_MERGED => "hammasi merge bölgan", "all merged";
    COMMITS_UNMERGED => "{n} ta commit merge bölmagan",
        "{n} commit{s} not merged";
    ON_REMOTE => "remoteʼda bor", "on the remote";
    ONLY_HERE => "faqat şu yerda", "only here";
    FILES_CHANGED => "lekin {n} fayl özgargan",
        "but {n} file{s} changed";
    NONE => "yöq", "none";
    NO_SESSION => "sessiya topilmadi", "no session found";
    DETACHED => "detached HEAD", "detached HEAD";
    TODAY => "bugun", "today";
    YESTERDAY => "keça", "yesterday";
    DOCKER_SUB => "image va build keşi", "images and build cache";
    BUILD_SUB => "node_modules, target, .next", "node_modules, target, .next";
    CAT_WORKTREES => "Worktreeʼlar", "Worktrees";
    CAT_PNPM => "pnpm store", "pnpm store";
    CAT_NPM => "npm keşi", "npm cache";
    CAT_DOCKER => "Docker", "Docker";
    CAT_DERIVED => "Xcode DerivedData", "Xcode DerivedData";
    CAT_LIBRARY => "Ilova keşlari", "App caches";
    CAT_BUILD => "Build papkalari", "Build folders";
    STEP_PNPM => "pnpm store prune", "pnpm store prune";
    STEP_BUILD => "build papkalari", "build folders";
    STEP_RUST => "Rust target", "Rust target";
    STEP_RUST_CAP => "Rust target profili", "Rust target profile";
    CAT_UV => "uv keşi", "uv cache";
    CAT_PLAYWRIGHT => "Playwright brauzerlari", "Playwright browsers";
    CAT_STREMIO => "Stremio keşi", "Stremio cache";
    WT_REMOVED => "{n} ta worktree öçirildi",
        "{n} worktree{s} removed";
    WT_LIGHTENED => "{n} ta worktree yengillatildi",
        "{n} worktree{s} lightened";
    ONE_REMOVED => "{name} öçirildi",
        "{name} removed";
    ONE_LIGHTENED => "{name} yengillatildi", "{name} lightened";
    ONE_FAILED => "{name}: bajarilmadi", "{name}: failed";
    AUTO => "avtomatik tozalaş", "automatic cleanup";
    MANUAL => "qölda, sizning roziligingiz bilan", "manual, with your approval";
    CLEAN_STARTED => "Tozalaş boşlandi", "Cleanup started";
    DELETE_STARTED => "Öçiriş boşlandi", "Delete started";
    LIGHTEN_STARTED => "Yengillatiş boşlandi",
        "Lighten started";
    KEEP_STARTED => "30 kunga qoldirildi", "Kept for 30 days";
    RUN_BUSY => "Boşqa tozalaş hali işlayapti, keyinroq urinib köring",
        "Another cleanup is still running, try again later";
    RUN_BUSY_NAMED => "Avval {job} tugaşi kerak: {state}",
        "Waiting for {job} to finish: {state}";
    RUN_QUEUED => "navbatda #{n}",
        "#{n} in the queue";
    RUN_STARTING => "boşlanyapti", "starting";
    RUN_RUNNING => "işlayapti", "running";
    RUN_ARCHIVING => "arxiv yozilyapti", "writing the archive";
    RUN_STOPPED => "Töxtatildi", "Stopped";
    JOB_CLEAN => "tozalaş", "cleanup";
    JOB_SCAN => "skan", "scan";
    JOB_DRY_RUN => "sinov tozalaş", "dry run";
    JOB_DELETE => "{name} öçirilişi", "deleting {name}";
    JOB_LIGHTEN => "{name} yengillatilişi", "lightening {name}";
    JOB_KEEP => "{name} qoldirilişi", "keeping {name}";
    REFUSED => "breatherd rad etdi: {msg}", "breatherd refused: {msg}";
    // Reasons.
    R_MERGED_CLEAN => "merge bölgan va toza", "merged and clean";
    R_PARKED => "böş turgan Desktop sloti", "idle Desktop slot";
    R_NOT_AGENT => "agent worktreeʼi emas", "not an agent worktree";
    R_MAIN => "asosiy nusxa", "main checkout";
    R_UNCOMMITTED => "{n} ta commit qilinmagan özgariş",
        "{n} uncommitted change{s}";
    R_LOCAL_FILES => "mahalliy fayllar bor", "has local files";
    R_LIVE_SESSION => "sessiya hali oçiq", "session still open";
    R_PROCESS => "içida jarayon işlayapti", "a process is running inside";
    R_RECENT => "yaqinda işlatilgan", "used recently";
    R_LOCKED => "git worktree lock qilingan",
        "locked with git worktree lock";
    R_UNKNOWN => "öqib bölmadi: {facts}", "could not read: {facts}";
    R_HIDDEN => "{n} ta yaşirin özgariş",
        "{n} hidden change{s}";
    R_REFLOG => "{n} ta commit faqat reflogda",
        "{n} commit{s} only in the reflog";
    R_SUBMODULES => "{n} ta submodule",
        "{n} submodule{s}";
    R_LEASED => "Claude Desktop band qilgan", "held by Claude Desktop";
    R_DESKTOP_SESSION => "Desktop sessiyasi yaqinda işlagan: {title}",
        "Desktop session active recently: {title}";
    R_IDLE_SESSION => "Desktop sessiyasi 14 kundan beri jim: {title}",
        "Desktop session idle for 14 days: {title}";
    R_JUST_CREATED => "yangi yaratilgan, bir soat ham ötmagan",
        "created under an hour ago";
    UNTITLED => "nomsiz", "untitled";
    // Facts that could not be read.
    U_HEAD => "HEAD", "HEAD";
    U_BASE => "asosiy branch", "base branch";
    U_MERGE => "merge holati", "merge state";
    U_STATUS => "git status", "git status";
    U_IGNORED => "ignored fayllar", "ignored files";
    U_PROCESSES => "jarayonlar", "processes";
    U_SESSIONS => "sessiyalar", "sessions";
    U_LAST_COMMIT => "oxirgi commit", "last commit";
    U_ACTIVITY => "oxirgi faollik", "last activity";
    U_INDEX => "git index", "git index";
    U_REFLOG => "reflog", "reflog";
    U_WORKTREE => "worktree tepasi", "worktree root";
    // Skips.
    S_MISSING => "{tool} topilmadi", "{tool} not found";
    S_TIMEOUT => "{tool} vaqtida tugamadi", "{tool} timed out";
    S_FAILED => "{tool} xato bilan tugadi", "{tool} failed";
    S_DOCKER_DOWN => "Docker işlamayapti", "Docker is not running";
    S_ENOUGH => "joy yetarli, kerak bölmadi",
        "enough free space, not needed";
    S_DRY_RUN => "sinov, heç narsa öçirilmadi", "dry run, nothing deleted";
    S_NOT_WORKTREE => "worktree emas", "not a worktree";
    S_SNOOZES => "snoozes.json öqilmadi, avtomatik öçiriş töxtatildi",
        "could not read snoozes.json, automatic delete paused";
    S_APP_RUNNING => "{app} oçiq turibdi", "{app} is open";
    S_PW_LINKS => "Playwright qaysi loyihada işlatilişi öqilmadi",
        "could not read which projects use Playwright";

}
}

pub mod disk_actions;

const MONTHS_UZ: [&str; 12] = [
    "yan", "fev", "mar", "apr", "may", "iyn", "iyl", "avg", "sen", "okt", "noy", "dek",
];
const MONTHS_EN: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Short month names, January first.
#[allow(non_snake_case)]
pub fn MONTHS() -> [&'static str; 12] {
    pick(MONTHS_UZ, MONTHS_EN)
}

/// The menubar line for jobs past the menu cap, such as `+59 yana`.
pub fn more_jobs(n: u32) -> String {
    format!("+{n} {}", MORE_JOBS())
}

/// "1 kun", "3 kun"; "1 day", "3 days".
pub fn days(n: i64) -> String {
    match language() {
        Language::Uzbek => format!("{n} {}", uz::DAYS),
        Language::English if n == 1 => "1 day".to_string(),
        Language::English => format!("{n} {}", en::DAYS),
    }
}

/// `{n}`, `{size}`, `{name}`... in a Disk string replaced by `value`.
pub fn fill(template: &str, key: &str, value: impl std::fmt::Display) -> String {
    let value = value.to_string();
    let out = template.replace(&format!("{{{key}}}"), &value);
    if key == "n" {
        out.replace("{s}", if value == "1" { "" } else { "s" })
    } else {
        out
    }
}

pub fn reason(r: &breather_proto::storage::Reason) -> String {
    use breather_proto::storage::Reason as R;
    match r {
        R::MergedClean => R_MERGED_CLEAN().to_string(),
        R::ParkedSlot => R_PARKED().to_string(),
        R::NotAgent => R_NOT_AGENT().to_string(),
        R::MainCheckout => R_MAIN().to_string(),
        R::Unmerged { commits, on_remote } => format!(
            "{}, {}",
            fill(COMMITS_UNMERGED(), "n", commits),
            if *on_remote { ON_REMOTE() } else { ONLY_HERE() }
        ),
        R::Uncommitted { files } => fill(R_UNCOMMITTED(), "n", files),
        R::LocalFiles { .. } => R_LOCAL_FILES().to_string(),
        R::LiveSession => R_LIVE_SESSION().to_string(),
        R::ProcessInside => R_PROCESS().to_string(),
        R::Recent => R_RECENT().to_string(),
        R::Locked => R_LOCKED().to_string(),
        R::Unknown { facts } => {
            let names: Vec<&str> = facts.iter().map(|f| unknown(*f)).collect();
            fill(R_UNKNOWN(), "facts", names.join(", "))
        }
        R::HiddenChanges { files } => fill(R_HIDDEN(), "n", files),
        R::ReflogOnly { commits } => fill(R_REFLOG(), "n", commits),
        R::Submodules { count } => fill(R_SUBMODULES(), "n", count),
        R::Leased => R_LEASED().to_string(),
        R::DesktopSession { title } => fill(
            R_DESKTOP_SESSION(),
            "title",
            title.as_deref().unwrap_or(UNTITLED()),
        ),
        R::IdleDesktopSession { title } => fill(
            R_IDLE_SESSION(),
            "title",
            title.as_deref().unwrap_or(UNTITLED()),
        ),
        R::JustCreated => R_JUST_CREATED().to_string(),
    }
}

pub fn unknown(u: breather_proto::storage::Unknown) -> &'static str {
    use breather_proto::storage::Unknown as U;
    match u {
        U::Head => U_HEAD(),
        U::Base => U_BASE(),
        U::Merge => U_MERGE(),
        U::Status => U_STATUS(),
        U::Ignored => U_IGNORED(),
        U::Processes => U_PROCESSES(),
        U::Sessions => U_SESSIONS(),
        U::LastCommit => U_LAST_COMMIT(),
        U::Activity => U_ACTIVITY(),
        U::Index => U_INDEX(),
        U::Reflog => U_REFLOG(),
        U::Worktree => U_WORKTREE(),
    }
}

pub fn skip(s: &breather_proto::storage::Skip) -> String {
    use breather_proto::storage::Skip as S;
    match s {
        S::MissingTool { tool } => fill(S_MISSING(), "tool", tool),
        S::Timeout { tool } => fill(S_TIMEOUT(), "tool", tool),
        S::Failed { tool } => fill(S_FAILED(), "tool", tool),
        S::DockerNotRunning => S_DOCKER_DOWN().to_string(),
        S::EnoughFree => S_ENOUGH().to_string(),
        S::DryRun => S_DRY_RUN().to_string(),
        S::NotAWorktree => S_NOT_WORKTREE().to_string(),
        S::SnoozesUnreadable => S_SNOOZES().to_string(),
        S::AppRunning { app } => fill(S_APP_RUNNING(), "app", app),
        S::PlaywrightLinksUnreadable => S_PW_LINKS().to_string(),
        S::NotAllowed
        | S::Gone
        | S::NotADirectory
        | S::Tracked
        | S::GitUnreadable
        | S::InUse
        | S::ProcessesUnreadable
        | S::RemoveFailed
        | S::NestedRepo
        | S::Unreadable
        | S::Stopped
        | S::Recent
        | S::BuildRunning
        | S::JobRunning
        | S::JobsUnreadable
        | S::RecentlyBuilt
        | S::AwaitingApproval => disk_actions::removal_skip(s)
            .unwrap_or_default()
            .to_string(),
    }
}

#[cfg(test)]
pub(crate) const ALL: &[&str] = &[
    uz::FOLDER_MAC,
    uz::OVERVIEW,
    uz::SEC_RUNNING,
    uz::SEC_WAITING,
    uz::SEC_OUTSIDE,
    uz::SEC_RECENT,
    uz::STOP,
    uz::ALLOW,
    uz::RESUME,
    uz::FROZEN,
    uz::STALLED,
    uz::STALLED_FOR,
    uz::FLAGGED,
    uz::FREEZE_ON,
    uz::FREEZE_OFF,
    uz::BREATHERD_DOWN,
    uz::OPEN_BREATHER,
    uz::QUIT,
    uz::CONFIRM_STOP,
    uz::CONFIRM_FREEZE,
    uz::ZONE_GREEN,
    uz::ZONE_YELLOW,
    uz::ZONE_RED,
    uz::NO_MODULES,
    uz::CONFIRM,
    uz::UNIT_MIN,
    uz::ORIGIN_CLAUDE,
    uz::ORIGIN_EDITOR,
    uz::ORIGIN_GIT_HOOK,
    uz::ORIGIN_TERMINAL,
    uz::ORIGIN_OTHER,
    uz::CANCEL,
    uz::FREEZE,
    uz::FREEZE_HINT,
    uz::FROZEN_COUNT,
    uz::AGO,
    uz::PRESSURE,
    uz::PRESSURE_NORMAL,
    uz::PRESSURE_WARN,
    uz::PRESSURE_CRITICAL,
    uz::ZONE_NOTE_YELLOW,
    uz::ZONE_NOTE_RED,
    uz::CHART_MEMORY,
    uz::CHART_SWAPIN,
    uz::IN_SWAP,
    uz::REASON_CRITICAL,
    uz::REASON_SWAPINS,
    uz::REASON_AVAILABLE_RED,
    uz::REASON_AVAILABLE_YELLOW,
    uz::CHART_CPU,
    uz::CHART_LOAD,
    uz::AXIS_NOW,
    uz::RULE_YELLOW,
    uz::RULE_RED,
    uz::CPU_P,
    uz::CPU_E,
    uz::TIMES,
    uz::LAST,
    uz::FAILED,
    uz::D_COMMAND,
    uz::D_FOLDER,
    uz::D_ORIGIN,
    uz::D_SESSION,
    uz::D_QUEUE_ID,
    uz::D_STARTED,
    uz::D_STALL_REASON,
    uz::D_STALL_QUIET,
    uz::D_WAITED,
    uz::D_RAN,
    uz::D_PEAK_P90,
    uz::D_DURATION_P50,
    uz::D_LAST_RUNS,
    uz::D_NO_RUNS,
    uz::PALETTE_HINT,
    uz::PALETTE_EMPTY,
    uz::FREEZE_CMD_ON,
    uz::FREEZE_CMD_OFF,
    uz::MORE_JOBS,
    uz::ALIAS_STOP,
    uz::ALIAS_ALLOW,
    uz::ALIAS_FREEZE,
    uz::NOTE_RED_TITLE,
    uz::NOTE_RED_BODY,
    uz::NOTE_WAIT_TITLE,
    uz::NOTE_WAIT_BODY,
    uz::NOTE_STALL_TITLE,
    uz::NOTE_STALL_BODY,
    uz::NOTE_DISK_LOW_TITLE,
    uz::NOTE_DISK_BODY,
];

#[cfg(test)]
pub(crate) const DISK_ALL: &[&str] = &[
    uz::FOLDER_DISK,
    uz::SEC_DECIDE,
    uz::SEC_CACHES,
    uz::SEC_HISTORY,
    uz::FREE,
    uz::FREE_OF,
    uz::NEXT_CLEAN,
    uz::CLEAN_NOW,
    uz::REVIEW_RUN,
    uz::REVIEW_STARTED,
    uz::CONFIRM_CLEAN,
    uz::NO_REPORT,
    uz::WOULD_REMOVE_TITLE,
    uz::WOULD_REMOVE_NOTE,
    uz::HELD_TITLE,
    uz::HELD_SUB,
    uz::REST_NOTE,
    uz::WORKTREE_NOTE,
    uz::HISTORY_TITLE,
    uz::HISTORY_NOTE,
    uz::HISTORY_EMPTY,
    uz::UNMEASURED,
    uz::ABOUT,
    uz::MORE_ITEMS,
    uz::MORE_TOTAL,
    uz::MORE_PAGE,
    uz::DAYS,
    uz::UNTOUCHED,
    uz::WORKTREE,
    uz::DELETE,
    uz::LIGHTEN,
    uz::KEEP,
    uz::CONFIRM_DELETE,
    uz::ARCHIVE_NOTE,
    uz::F_SIZE,
    uz::F_UNTOUCHED,
    uz::F_COMMITS,
    uz::F_LOCAL,
    uz::F_BRANCH,
    uz::F_PATH,
    uz::COMMITS_UNKNOWN,
    uz::F_HIDDEN,
    uz::HIDDEN_VALUE,
    uz::F_SUBMODULES,
    uz::SUBMODULES_VALUE,
    uz::SHOW_LESS,
    uz::COMMITS_MERGED,
    uz::COMMITS_UNMERGED,
    uz::ON_REMOTE,
    uz::ONLY_HERE,
    uz::FILES_CHANGED,
    uz::NONE,
    uz::NO_SESSION,
    uz::DETACHED,
    uz::TODAY,
    uz::YESTERDAY,
    MONTHS_UZ[0],
    MONTHS_UZ[1],
    MONTHS_UZ[2],
    MONTHS_UZ[3],
    MONTHS_UZ[4],
    MONTHS_UZ[5],
    MONTHS_UZ[6],
    MONTHS_UZ[7],
    MONTHS_UZ[8],
    MONTHS_UZ[9],
    MONTHS_UZ[10],
    MONTHS_UZ[11],
    uz::DOCKER_SUB,
    uz::BUILD_SUB,
    uz::CAT_WORKTREES,
    uz::CAT_PNPM,
    uz::CAT_NPM,
    uz::CAT_DOCKER,
    uz::CAT_DERIVED,
    uz::CAT_LIBRARY,
    uz::CAT_BUILD,
    uz::STEP_PNPM,
    uz::STEP_BUILD,
    uz::STEP_RUST,
    uz::STEP_RUST_CAP,
    uz::CAT_UV,
    uz::CAT_PLAYWRIGHT,
    uz::CAT_STREMIO,
    uz::WT_REMOVED,
    uz::WT_LIGHTENED,
    uz::ONE_REMOVED,
    uz::ONE_LIGHTENED,
    uz::ONE_FAILED,
    uz::AUTO,
    uz::AUTO_OFF,
    uz::MANUAL,
    uz::CLEAN_STARTED,
    uz::DELETE_STARTED,
    uz::LIGHTEN_STARTED,
    uz::KEEP_STARTED,
    uz::RUN_BUSY,
    uz::RUN_BUSY_NAMED,
    uz::RUN_QUEUED,
    uz::RUN_STARTING,
    uz::RUN_RUNNING,
    uz::RUN_ARCHIVING,
    uz::RUN_STOPPED,
    uz::JOB_CLEAN,
    uz::JOB_SCAN,
    uz::JOB_DRY_RUN,
    uz::JOB_DELETE,
    uz::JOB_LIGHTEN,
    uz::JOB_KEEP,
    uz::REFUSED,
    uz::R_MERGED_CLEAN,
    uz::R_PARKED,
    uz::R_NOT_AGENT,
    uz::R_MAIN,
    uz::R_UNCOMMITTED,
    uz::R_LOCAL_FILES,
    uz::R_LIVE_SESSION,
    uz::R_PROCESS,
    uz::R_RECENT,
    uz::R_LOCKED,
    uz::R_UNKNOWN,
    uz::R_HIDDEN,
    uz::R_REFLOG,
    uz::R_SUBMODULES,
    uz::R_LEASED,
    uz::R_DESKTOP_SESSION,
    uz::R_IDLE_SESSION,
    uz::R_JUST_CREATED,
    uz::UNTITLED,
    uz::U_HEAD,
    uz::U_BASE,
    uz::U_MERGE,
    uz::U_STATUS,
    uz::U_IGNORED,
    uz::U_PROCESSES,
    uz::U_SESSIONS,
    uz::U_LAST_COMMIT,
    uz::U_ACTIVITY,
    uz::U_INDEX,
    uz::U_REFLOG,
    uz::U_WORKTREE,
    uz::S_MISSING,
    uz::S_TIMEOUT,
    uz::S_FAILED,
    uz::S_DOCKER_DOWN,
    uz::S_ENOUGH,
    uz::S_DRY_RUN,
    uz::S_NOT_WORKTREE,
    uz::S_SNOOZES,
    uz::S_APP_RUNNING,
    uz::S_PW_LINKS,
];

/// English technical terms that legitimately contain `sh` or `ch`.
#[cfg(test)]
pub(crate) const ENGLISH_TERMS: &[&str] = &["branch", "detached", "archive", "keychain", "cache"];

/// True when `s`, with English terms removed, has no old-alphabet spelling.
#[cfg(test)]
pub(crate) fn new_alphabet(s: &str) -> bool {
    let mut lower = s.to_lowercase();
    for term in ENGLISH_TERMS {
        lower = lower.replace(term, "");
    }
    ["o'", "g'", "oʻ", "gʻ", "sh", "ch"]
        .iter()
        .all(|old| !lower.contains(old))
}

#[cfg(test)]
mod tests {
    use super::{ALL, DISK_ALL, PAIRS, more_jobs, new_alphabet};
    use crate::settings::Language;

    #[test]
    fn english_is_the_default() {
        assert_eq!(super::language(), Language::English);
        assert_eq!(super::OVERVIEW(), super::en::OVERVIEW);
    }

    #[test]
    fn days_are_singular_for_one() {
        assert_eq!(super::days(1), "1 day");
        assert_eq!(super::days(0), "0 days");
        assert_eq!(super::days(21), "21 days");
        super::set_language(Language::Uzbek);
        assert_eq!(super::days(1), "1 kun");
        super::set_language(Language::English);
    }

    #[test]
    fn more_jobs_line() {
        assert_eq!(more_jobs(59), "+59 more");
    }

    #[test]
    fn counts_take_the_english_plural() {
        assert_eq!(
            super::fill(super::WT_REMOVED(), "n", 1),
            "1 worktree removed"
        );
        assert_eq!(
            super::fill(super::WT_REMOVED(), "n", 3),
            "3 worktrees removed"
        );
        super::set_language(Language::Uzbek);
        assert!(!super::fill(super::WT_REMOVED(), "n", 3).contains('{'));
        super::set_language(Language::English);
    }

    /// True when `s` is plain English: ASCII, plus the typographic marks a label may use.
    fn plain_english(s: &str) -> bool {
        s.chars().all(|c| c.is_ascii() || "…⌘·–—→←↑↓≈×".contains(c))
    }

    #[test]
    fn the_english_side_is_plain_english() {
        // Each language is named in itself, whichever language is on.
        for (name, _, en) in PAIRS.iter().filter(|(n, _, _)| *n != "SET_LANGUAGE_UZ") {
            assert!(
                plain_english(en),
                "{name}: {en:?} has non-English characters"
            );
        }
        assert!(super::MONTHS_EN.iter().all(|m| plain_english(m)));
    }

    #[test]
    fn no_old_spelling_of_hech() {
        // "hech" is "heç" in the 2026 alphabet, never "hiç".
        for s in ALL.iter().chain(DISK_ALL) {
            assert!(!s.to_lowercase().contains("hiç"), "{s:?}");
        }
        assert!(DISK_ALL.contains(&super::uz::NO_REPORT));
        assert!(DISK_ALL.contains(&super::uz::REVIEW_RUN));
        assert!(DISK_ALL.contains(&super::uz::CONFIRM_CLEAN));
    }

    #[test]
    fn the_uzbek_side_uses_the_new_alphabet() {
        for s in ALL.iter().chain(DISK_ALL) {
            assert!(!s.is_empty());
            assert!(new_alphabet(s), "{s:?} contains an old spelling");
        }
        // "English" names the language in itself; every other word is checked.
        for (name, uz, _) in PAIRS {
            let text = uz.replace("English", "");
            assert!(
                new_alphabet(&text),
                "{name}: {uz:?} contains an old spelling"
            );
        }
    }

    /// The `{name}` slots of a template, sorted; `{s}` is the English plural ending.
    fn slots(s: &str) -> Vec<&str> {
        let mut out: Vec<&str> = s
            .split('{')
            .skip(1)
            .filter_map(|rest| rest.split_once('}').map(|(slot, _)| slot))
            .filter(|slot| *slot != "s")
            .collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn every_key_has_both_languages_with_the_same_slots() {
        for (name, uz, en) in PAIRS {
            assert!(!uz.is_empty(), "{name} has no Uzbek text");
            assert!(!en.trim().is_empty(), "{name} has no English text");
            assert_eq!(slots(uz), slots(en), "{name}: slots differ");
            assert!(
                !uz.contains("{s}"),
                "{name}: the plural ending is English-only"
            );
        }
        assert!(super::MONTHS_EN.iter().all(|m| !m.is_empty()));
    }

    #[test]
    fn keys_follow_the_chosen_language() {
        assert_eq!(super::OVERVIEW(), "Overview");
        assert_eq!(super::MONTHS()[11], "Dec");
        super::set_language(Language::Uzbek);
        assert_eq!(super::OVERVIEW(), "Umumiy holat");
        assert_eq!(super::MONTHS()[11], "dek");
        assert_eq!(more_jobs(3), "+3 yana");
        super::set_language(Language::English);
        assert_eq!(super::OVERVIEW(), "Overview");
    }

    fn reasons_and_skips() -> Vec<String> {
        use breather_proto::storage::{Reason as R, Skip as S, Unknown as U};
        let reasons = [
            R::MergedClean,
            R::ParkedSlot,
            R::NotAgent,
            R::MainCheckout,
            R::Unmerged {
                commits: 3,
                on_remote: false,
            },
            R::Uncommitted { files: 6 },
            R::LocalFiles {
                names: vec![".env.local".into()],
                more: 0,
            },
            R::LiveSession,
            R::ProcessInside,
            R::Recent,
            R::Locked,
            R::Unknown {
                facts: vec![U::Head, U::Reflog, U::Worktree],
            },
            R::HiddenChanges { files: 1 },
            R::ReflogOnly { commits: 2 },
            R::Submodules { count: 1 },
            R::Leased,
            R::DesktopSession { title: None },
            R::IdleDesktopSession {
                title: Some("Fix login".into()),
            },
            R::JustCreated,
        ];
        let skips = [
            S::MissingTool {
                tool: "pnpm".into(),
            },
            S::Timeout { tool: "du".into() },
            S::Failed { tool: "npm".into() },
            S::DockerNotRunning,
            S::EnoughFree,
            S::DryRun,
            S::NotAWorktree,
            S::SnoozesUnreadable,
            S::AppRunning {
                app: "Stremio".into(),
            },
            S::PlaywrightLinksUnreadable,
            S::NotAllowed,
            S::Gone,
            S::NotADirectory,
            S::Tracked,
            S::GitUnreadable,
            S::InUse,
            S::ProcessesUnreadable,
            S::RemoveFailed,
        ];
        reasons
            .iter()
            .map(super::reason)
            .chain(skips.iter().map(super::skip))
            .collect()
    }

    #[test]
    fn every_reason_and_skip_has_english_text() {
        use breather_proto::storage::Reason as R;
        for t in reasons_and_skips() {
            assert!(!t.contains('{'), "{t:?} has an unfilled slot");
            assert!(plain_english(&t), "{t:?} has non-English characters");
        }
        let unmerged = |commits, on_remote| super::reason(&R::Unmerged { commits, on_remote });
        assert_eq!(unmerged(3, true), "3 commits not merged, on the remote");
        assert_eq!(unmerged(1, false), "1 commit not merged, only here");
    }

    #[test]
    fn every_reason_and_skip_has_uzbek_text() {
        use breather_proto::storage::Reason as R;
        super::set_language(Language::Uzbek);
        for t in reasons_and_skips() {
            assert!(!t.contains('{'), "{t:?} has an unfilled slot");
            assert!(new_alphabet(&t), "{t:?} contains an old spelling");
        }
        assert_eq!(
            super::reason(&R::Unmerged {
                commits: 3,
                on_remote: true
            }),
            "3 ta commit merge bölmagan, remoteʼda bor"
        );
        super::set_language(Language::English);
    }
}
