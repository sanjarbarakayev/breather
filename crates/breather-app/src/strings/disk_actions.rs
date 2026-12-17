//! Disk page texts for storage runs in the hero, category pages and removals, in Uzbek
//! (2026 alphabet) and English. Kept apart from `strings.rs`, which is already long.

use super::pick;

texts! {
follow {
    // ---- the hero while a run is on, and its result ---------------------------------
    RUN_CAP_STARTING => "Boşlanyapti", "Starting";
    RUN_CAP_QUEUED => "Navbatda #{n}", "Queued #{n}";
    RUN_CAP_CLEAN => "Tozalanyapti, {t}", "Cleaning, {t}";
    RUN_CAP_DRY_RUN => "Sinov ketyapti, {t}", "Dry run, {t}";
    RUN_CAP_SCAN => "Tekşirilyapti, {t}", "Scanning, {t}";
    RUN_CAP_REMOVE => "Öçirilyapti, {t}", "Removing, {t}";
    RUN_CAP_ARCHIVE => "Arxiv yozilyapti, {t}", "Writing the archive, {t}";
    RUN_CAP_LIGHTEN => "Yengillatilyapti, {t}", "Lightening, {t}";
    RUN_CAP_KEEP => "Saqlanyapti, {t}", "Saving, {t}";
    JOB_REMOVE_ONE => "{name} öçirilişi", "removing {name}";
    JOB_REMOVE_MANY => "{n} ta papka öçirilişi", "removing {n} folders";
    REMOVE_STARTED => "Öçiriş boşlandi", "Removal started";
    FREED => "{size} böşadi", "{size} freed";
    FREED_NONE => "joy böşamadi", "nothing freed";
    FREED_UNMEASURED => "böşagan joy ölçanmadi", "freed space not measured";
    RESULT_CLEAN => "Tozalandi: {freed}", "Cleaned: {freed}";
    RESULT_AUTO_CLEAN => "Avtomatik tozalaş: {freed}", "Automatic cleanup: {freed}";
    RESULT_REMOVED_ONE => "{name} öçirildi: {freed}", "{name} removed: {freed}";
    RESULT_REMOVED_MANY => "{n} ta papka öçirildi: {freed}", "{n} folders removed: {freed}";
    RESULT_LEFT => "{n} tasi qoldi", "{n} left in place";
    RESULT_REMOVED_NONE => "Heç narsa öçirilmadi: {why}", "Nothing removed: {why}";
    RESULT_DELETED => "{name} öçirildi: {freed}", "{name} deleted: {freed}";
    RESULT_LIGHTENED => "{name} yengillatildi: {freed}", "{name} lightened: {freed}";
    RESULT_DRY_RUN => "Sinov tugadi: heç narsa öçirilmadi", "Dry run done: nothing was deleted";
    RESULT_SCAN => "Skan tugadi", "Scan finished";
    RESULT_LINK => "Tarixda körsatiş", "Show in history";

    // ---- what the automatic cleanup asks to delete ----------------------------------
    APPROVAL_TITLE => "Öçirişdan oldin tasdiq kutilyapti ({n} ta)",
        "Waiting for your approval before deletion ({n})";
    APPROVE => "Tasdiqlaş", "Approve";
    APPROVE_CONFIRM => "{n} ta papkani öçirişga va haqiqiy tozalaşga ruxsat berasizmi?",
        "Allow deleting the listed folders ({n}) and running real cleanups?";
    APPROVE_YES => "Ha, tasdiqla", "Yes, approve";
    APPROVED => "Tasdiqlandi", "Approved";

    // ---- what the last automatic cleanup did for one category ------------------------
    LAST_FREED => "{when} tozalaş: {size} böşadi", "{when} cleanup: {size} freed";
    LAST_NONE => "{when} tozalaş tegmadi", "{when} cleanup left it alone";
    LAST_NONE_RULE => "{when} tozalaş tegmadi (14 kunlik qoida)",
        "{when} cleanup left it alone (14-day rule)";
    LAST_WHY => "{when} tozalaş: {why}", "{when} cleanup: {why}";
    NO_AUTO => "avtomatik tozalaş bunga tegmaydi", "the automatic cleanup leaves this alone";
    NO_AUTO_YET => "avtomatik tozalaş hali tegmagan", "no automatic cleanup has touched it yet";

    // ---- category page ----------------------------------------------------------------
    ENTRIES_TITLE => "Eng katta papkalar", "Largest folders";
    ENTRY_UNTOUCHED => "{days} tegilmagan", "untouched {days}";
    ENTRY_USED_TODAY => "bugun işlatilgan", "used today";
    ENTRY_REMOVE => "Öçiriş", "Remove";
    SORT_NAME => "Nomi", "Name";
    SORT_UNTOUCHED => "Tegilmagan", "Untouched";
    SORT_SIZE => "Hajm", "Size";
    REVEAL => "Finderʼda körsatiş", "Show in Finder";
    REVEAL_GONE => "Papka endi yöq: uning ota papkasi oçildi",
        "The folder is gone: its parent folder was opened";
    ENTRY_YES => "Ha, öçir", "Yes, remove";
    ENTRY_NO => "Bekor", "Cancel";
    ENTRY_FIXED => "öçirib bölmaydi", "cannot be removed";
    ENTRIES_MORE => "Yana {n} ta kiçikroq papka bor", "{n} smaller folder{s} not listed";
    ENTRIES_EMPTY => "Bu yerda papka topilmadi", "No folders found here";
    BULK => "14+ kun tegilmagan hammasini öçiriş ({n} ta, {size})",
        "Remove everything untouched 14+ days ({n}, {size})";
    BULK_CONFIRM => "14+ kun tegilmagan {n} ta papka öçirilsinmi, jami {size}?",
        "Remove {n} folder{s} untouched 14+ days, {size} in total?";
    BULK_LISTED => "Körsatilgan 14+ kunlik papkalarni öçiriş ({n} ta, {size})",
        "Remove the listed folders untouched 14+ days ({n}, {size})";
    BULK_CONFIRM_LISTED =>
        "Körsatilgan 14+ kunlik {n} ta papka öçirilsinmi, jami {size}? Röyxatdan taşqaridagilarga tegilmaydi.",
        "Remove the {n} listed folder{s} untouched 14+ days, {size} in total? Folders not listed stay.";
    AT_LEAST => "kamida {size}", "at least {size}";
    BULK_CAPPED => "Ular {total} ta: bir yöla eng kattasi {n} tasi olinadi.",
        "{total} qualify: the {n} largest are taken at once.";
    CAT_AUTO => "Avtomatik tozalaş", "Automatic cleanup";
    PNPM_LINKS =>
        "pnpm node_modules asosan pnpm storeʼga hard link: öçirilsa körsatilgan hajmdan kamroq joy böşaydi.",
        "pnpm node_modules are mostly hard links into the pnpm store: removing them frees less than their listed size.";

    // ---- history ----------------------------------------------------------------------
    REMOVE_MANUAL => "qöl bilan, tasdiqingiz bilan", "manual, with your approval";
    ENTRY_REMOVED => "{name} öçirildi", "{name} removed";
    ENTRY_SKIPPED => "{name}: {why}", "{name}: {why}";
    HIST_REMOVED_MANY => "{n} ta papka öçirildi", "{n} folders removed";
    LOG_TITLE => "Tozalaş natijasi", "Cleanup result";

    // ---- why a path was not removed ---------------------------------------------------
    S_NOT_ALLOWED => "bu joyni öçiriş mumkin emas", "not a path this category may remove";
    S_GONE => "endi yöq", "no longer there";
    S_NOT_DIR => "papka emas, symlink yoki fayl", "not a folder, a symlink or a file";
    S_TRACKED => "Git kuzatadi", "tracked by git";
    S_GIT_UNREADABLE => "git holatini öqib bölmadi", "git state could not be read";
    S_IN_USE => "işlatilyapti, içida jarayon bor", "in use, a process is running inside";
    S_PROCS_UNREADABLE => "jarayonlarni öqib bölmadi", "running processes could not be listed";
    S_REMOVE_FAILED => "öçiriş yarmida xato berdi", "removing failed part-way";
    S_NESTED_REPO => "içida boşqa git repo yoki worktree bor",
        "another git repo or worktree lives inside";
    S_UNREADABLE => "öqib bölmadi", "could not be read";
    S_RECENT => "14 kun içida işlatilgan yoki vaqtini öqib bölmadi",
        "used in the last 14 days, or the time could not be read";
    S_STOPPED => "töxtatildi, bir qismi öçgan bölişi mumkin",
        "stopped, part of it may be gone";
    S_BUILD_RUNNING => "cargo build qilyapti", "cargo is building there";
    S_JOB_RUNNING => "bu repoda jarayon işlayapti", "a job runs in that repo";
    S_JOBS_UNREADABLE => "işlayotgan jarayonlar nomaʼlum", "running jobs could not be listed";
    S_RECENTLY_BUILT => "oxirgi bir soatda build qilingan", "built within the last hour";
    S_AWAITING => "tasdiq kutilyapti", "waiting for approval";
    S_APP_WORKING => "{app} işlab turibdi", "{app} is running";

    // ---- what each category is and what removing it costs -----------------------------
    EX_WORKTREES =>
        "Agent worktreeʼlari: tozalaş merge bölganlarini arxivlab öçiradi, qolganini siz hal qilasiz.",
        "Agent worktrees: the cleanup archives and deletes merged ones, you decide the rest.";
    EX_PNPM =>
        "pnpm store: loyihalar bölişadigan paketlar. Avtomatik tozalaş faqat heç bir loyiha işlatmaydiganlarini olib taşlaydi; qolgani keyingi pnpm install uçun kerak.",
        "pnpm store: packages the projects share. The automatic cleanup only drops the ones no project uses; the rest is needed by the next pnpm install.";
    EX_NPM =>
        "npm keşi (~/.npm): yuklab olingan paketlar nusxasi. Avtomatik tozalaş uni boşatadi; keyingi npm install paketlarni qayta yuklaydi.",
        "npm cache (~/.npm): copies of downloaded packages. The automatic cleanup empties it; the next npm install downloads them again.";
    EX_DOCKER =>
        "Docker image va build keşi. Avtomatik tozalaş faqat işlatilmayotganlarini olib taşlaydi; Docker işlamasa tegmaydi.",
        "Docker images and build cache. The automatic cleanup only drops unused ones, and leaves it alone while Docker is not running.";
    EX_DERIVED =>
        "Xcode DerivedData: build natijalari va indeks. Öçirilsa Xcode keyingi buildda qayta yaratadi, u buildi sekinroq böladi. Avtomatik tozalaş 14 kun tegilmagan loyihalarni öçiradi.",
        "Xcode DerivedData: build products and the index. Xcode rebuilds them on the next build, which is slower. The automatic cleanup removes projects untouched 14 days.";
    EX_LIBRARY =>
        "Ilovalar keşi (~/Library/Caches): öçirilsa ilova uni özi qayta yozadi, birinçi oçilişi sekinroq böladi. Avtomatik tozalaş bularga tegmaydi.",
        "App caches (~/Library/Caches): an app writes its cache again when it is removed, and opens slower the first time. The automatic cleanup leaves these alone.";
    EX_BUILD =>
        "node_modules, .next, dist, .turbo, target: qayta yaratiladi, lekin keyingi işda pnpm install yoki build kerak böladi. Avtomatik tozalaş faqat 14 kun tegilmagan .next/cache va node_modules/.vite ni tozalaydi.",
        "node_modules, .next, dist, .turbo, target: they are rebuilt, but the next work there needs pnpm install or a build first. The automatic cleanup only clears .next/cache and node_modules/.vite untouched 14 days.";
    EX_UV =>
        "uv keşi: Python paketlari nusxasi. Avtomatik tozalaş faqat işlatilmaydiganlarini olib taşlaydi (uv prune).",
        "uv cache: copies of Python packages. The automatic cleanup only drops unused ones (uv prune).";
    EX_PLAYWRIGHT =>
        "Playwright brauzerlari: heç bir loyiha işlatmaydigan versiyalarni avtomatik tozalaş olib taşlaydi; kerak bölsa playwright install qayta yuklaydi.",
        "Playwright browsers: the automatic cleanup drops versions no project uses; playwright install downloads them again when needed.";
    EX_STREMIO =>
        "Stremio striming keşi. Avtomatik tozalaş 14 kun tegilmagan qismlarini olib taşlaydi; Stremio oçiq bölsa tegmaydi.",
        "Stremio streaming cache. The automatic cleanup drops parts untouched 14 days, and leaves it alone while Stremio is open.";
}
}

/// The fixed text of a removal-only skip; `None` for the cleanup's own skips.
pub fn removal_skip(s: &breather_proto::storage::Skip) -> Option<&'static str> {
    use breather_proto::storage::Skip as S;
    Some(match s {
        S::NotAllowed => S_NOT_ALLOWED(),
        S::Gone => S_GONE(),
        S::NotADirectory => S_NOT_DIR(),
        S::Tracked => S_TRACKED(),
        S::GitUnreadable => S_GIT_UNREADABLE(),
        S::InUse => S_IN_USE(),
        S::ProcessesUnreadable => S_PROCS_UNREADABLE(),
        S::RemoveFailed => S_REMOVE_FAILED(),
        S::NestedRepo => S_NESTED_REPO(),
        S::Unreadable => S_UNREADABLE(),
        S::Recent => S_RECENT(),
        S::Stopped => S_STOPPED(),
        S::BuildRunning => S_BUILD_RUNNING(),
        S::JobRunning => S_JOB_RUNNING(),
        S::JobsUnreadable => S_JOBS_UNREADABLE(),
        S::RecentlyBuilt => S_RECENTLY_BUILT(),
        S::AwaitingApproval => S_AWAITING(),
        _ => return None,
    })
}

/// Why one entry cannot be removed, or was not: on its row and in the history.
pub fn entry_skip(s: &breather_proto::storage::Skip) -> String {
    use breather_proto::storage::Skip as S;
    match s {
        S::AppRunning { app } => super::fill(S_APP_WORKING(), "app", app),
        other => removal_skip(other).map_or_else(|| super::skip(other), str::to_string),
    }
}

#[cfg(test)]
mod tests {
    use super::PAIRS;
    use crate::strings::new_alphabet;

    #[test]
    fn uzbek_uses_the_new_alphabet_and_english_keeps_the_slots() {
        for (name, uz, en) in PAIRS {
            assert!(!uz.is_empty() && !en.trim().is_empty(), "{name}");
            assert!(new_alphabet(uz), "{name}: {uz:?} contains an old spelling");
            assert!(!uz.to_lowercase().contains("hiç"), "{name}");
            let slots = |s: &str| {
                let mut v: Vec<String> = s
                    .split('{')
                    .skip(1)
                    .filter_map(|r| r.split_once('}').map(|(slot, _)| slot.to_string()))
                    // `{s}` is the English plural ending `fill` adds after a count.
                    .filter(|slot| slot != "s")
                    .collect();
                v.sort();
                v
            };
            assert_eq!(slots(uz), slots(en), "{name}: slots differ");
        }
    }
}
