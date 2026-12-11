//! Расположение рабочих файлов и синхронизация с ресурсами из установщика.
//!
//! Установщик кладёт zapret2 (winws2, Lua, фейки) и списки в каталог ресурсов
//! (Program Files, только чтение). При запуске всё нужное копируется в
//! %LOCALAPPDATA%\Zapret2GUI, где файлы можно обновлять и редактировать.

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::util::{hidden_command, version_cmp};

pub const BUILTIN_LISTS: &[&str] = &["youtube", "discord"];
pub const USER_LISTS: &[&str] = &["user", "exclude"];

/// Встроенные копии базовых списков на случай, если папка lists рядом с exe
/// отсутствует или повреждена (например, при ручном переносе одного exe).
fn embedded_list(name: &str) -> Option<&'static str> {
    match name {
        "youtube" => Some(include_str!("../../resources/lists/youtube.txt")),
        "discord" => Some(include_str!("../../resources/lists/discord.txt")),
        "user" => Some(include_str!("../../resources/lists/user.txt")),
        "exclude" => Some(include_str!("../../resources/lists/exclude.txt")),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct Paths {
    /// Рабочий каталог winws2 (%LOCALAPPDATA%\Zapret2GUI или папка data рядом с exe в portable-режиме).
    pub root: PathBuf,
    pub engine: PathBuf,
    pub lists: PathBuf,
    /// Каталог в LocalLow: winws2 после старта понижает себе уровень целостности до low
    /// и писать (автосписок) может только сюда.
    pub low: PathBuf,
    pub resources: PathBuf,
    /// Стратегии и встроенные списки, загруженные из репозитория на GitHub.
    pub remote: PathBuf,
    /// Портативный режим: включён, если рядом с exe создан файл или папка `portable`.
    pub portable: bool,
}

impl Paths {
    pub fn new(resources: PathBuf) -> Result<Self, String> {
        let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
        let portable = exe_dir
            .as_ref()
            .map(|d| d.join("portable").exists() || d.join("portable.txt").exists())
            .unwrap_or(false);

        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let root = if portable {
            exe_dir.unwrap().join("data")
        } else {
            local.clone().ok_or("Не найдена переменная LOCALAPPDATA")?.join("Zapret2GUI")
        };
        // Автосписок всегда кладем в LocalLow (если он есть), чтобы winws2 с пониженной целостностью мог туда писать.
        let low = local
            .and_then(|l| l.parent().map(|p| p.join("LocalLow").join("Zapret2GUI")))
            .unwrap_or_else(|| root.join("low"));
        let p = Paths {
            engine: root.join("engine"),
            lists: root.join("lists"),
            remote: root.join("remote"),
            root,
            low,
            resources,
            portable,
        };
        p.ensure_dirs()?;
        Ok(p)
    }

    pub fn ensure_dirs(&self) -> Result<(), String> {
        for d in [&self.root, &self.engine, &self.lists, &self.low] {
            fs::create_dir_all(d).map_err(|e| format!("Не удалось создать {}: {e}", d.display()))?;
        }
        Ok(())
    }

    pub fn winws(&self) -> PathBuf {
        self.engine.join("bin").join("winws2.exe")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    /// Откуда брать стратегии и встроенные списки: из загруженной с GitHub копии,
    /// если она новее встроенной в установщик, иначе из ресурсов приложения.
    pub fn content_dir(&self) -> PathBuf {
        let v = |d: &Path| {
            fs::read_to_string(d.join("presets.json"))
                .map(|t| crate::content::version_of(&t))
                .unwrap_or(0)
        };
        if v(&self.remote) > v(&self.resources) {
            self.remote.clone()
        } else {
            self.resources.clone()
        }
    }

    pub fn content_version(&self) -> u64 {
        fs::read_to_string(self.presets_file())
            .map(|t| crate::content::version_of(&t))
            .unwrap_or(0)
    }

    pub fn presets_file(&self) -> PathBuf {
        self.content_dir().join("presets.json")
    }

    /// Обновляет встроенные списки (YouTube, Discord) в рабочем каталоге.
    pub fn sync_builtin_lists(&self) -> Result<(), String> {
        fs::create_dir_all(&self.lists).map_err(|e| format!("Не удалось создать {}: {e}", self.lists.display()))?;
        let content_dir = self.content_dir();
        let src_dir = content_dir.join("lists");
        let res_dir = self.resources.join("lists");
        for name in BUILTIN_LISTS {
            let file = format!("{name}.txt");
            let dst = self.lists.join(&file);
            let primary = src_dir.join(&file);
            let fallback = res_dir.join(&file);
            if primary.exists() {
                fs::copy(&primary, &dst)
                    .map_err(|e| format!("Не удалось скопировать список {name}: {e}"))?;
            } else if fallback.exists() {
                fs::copy(&fallback, &dst)
                    .map_err(|e| format!("Не удалось скопировать список {name}: {e}"))?;
            } else if let Some(text) = embedded_list(name) {
                fs::write(&dst, text)
                    .map_err(|e| format!("Не удалось записать встроенный список {name}: {e}"))?;
            } else {
                return Err(format!("Не найден встроенный список {file}"));
            }
        }
        // Наборы сайтов (lists/packs/*.txt): сначала встроенные, затем поверх — из remote.
        let packs_dst = self.lists.join("packs");
        let mut pack_dirs = vec![res_dir.join("packs")];
        if content_dir != self.resources {
            pack_dirs.push(src_dir.join("packs"));
        }
        for packs_src in pack_dirs {
            if packs_src.is_dir() {
                fs::create_dir_all(&packs_dst).map_err(|e| e.to_string())?;
                for entry in fs::read_dir(&packs_src).map_err(|e| e.to_string())?.flatten() {
                    let p = entry.path();
                    if p.extension().map(|e| e == "txt").unwrap_or(false) {
                        let _ = fs::copy(&p, packs_dst.join(entry.file_name()));
                    }
                }
            }
        }
        Ok(())
    }

    /// Создаёт недостающие пользовательские списки (user, exclude, autohostlist).
    pub fn ensure_user_lists(&self) -> Result<(), String> {
        fs::create_dir_all(&self.lists).map_err(|e| format!("Не удалось создать {}: {e}", self.lists.display()))?;
        fs::create_dir_all(&self.low).map_err(|e| format!("Не удалось создать {}: {e}", self.low.display()))?;
        let res_lists = self.resources.join("lists");
        for name in USER_LISTS {
            let file = format!("{name}.txt");
            let dst = self.lists.join(&file);
            if dst.exists() {
                continue;
            }
            let src = res_lists.join(&file);
            if src.exists() {
                fs::copy(&src, &dst).map_err(|e| format!("Не удалось скопировать список {name}: {e}"))?;
            } else if let Some(text) = embedded_list(name) {
                fs::write(&dst, text).map_err(|e| format!("Не удалось создать список {name}: {e}"))?;
            }
        }
        if !self.auto_list().exists() {
            let _ = fs::write(self.auto_list(), "");
        }
        Ok(())
    }

    /// Гарантирует наличие рабочих каталогов и всех списков перед запуском winws2.
    pub fn ensure_lists(&self) -> Result<(), String> {
        self.ensure_dirs()?;
        let missing_builtin = BUILTIN_LISTS
            .iter()
            .any(|name| !self.lists.join(format!("{name}.txt")).exists());
        if missing_builtin {
            self.sync_builtin_lists()?;
        }
        self.ensure_user_lists()?;
        Ok(())
    }

    pub fn auto_list(&self) -> PathBuf {
        self.low.join("autohostlist.txt")
    }

    pub fn list_file(&self, name: &str) -> Option<PathBuf> {
        if name == "auto" {
            return Some(self.auto_list());
        }
        if BUILTIN_LISTS.contains(&name) || USER_LISTS.contains(&name) {
            return Some(self.lists.join(format!("{name}.txt")));
        }
        // Наборы сайтов: "pack:telegram" -> lists/packs/telegram.txt (только чтение).
        if let Some(id) = name.strip_prefix("pack:") {
            if crate::presets::valid_pack_id(id) {
                return Some(self.lists.join("packs").join(format!("{id}.txt")));
            }
        }
        None
    }

    pub fn engine_version(&self) -> String {
        read_version(&self.engine.join("version.txt"))
    }

    pub fn bundled_engine_version(&self) -> String {
        read_version(&self.resources.join("engine").join("version.txt"))
    }

    /// На ARM64 подменяет драйвер WinDivert на ARM64-версию (x64-драйвер там не загрузится).
    /// Вызывается после любой установки или обновления движка.
    pub fn apply_arm64_driver(&self) -> Result<(), String> {
        if !crate::platform::is_arm64() {
            return Ok(());
        }
        let src = self.resources.join("arm64").join("WinDivert64.sys");
        let dst = self.engine.join("bin").join("WinDivert64.sys");
        let Ok(want) = fs::read(&src) else { return Ok(()) };
        if fs::read(&dst).map(|have| have == want).unwrap_or(false) {
            return Ok(());
        }
        release_driver();
        fs::write(&dst, want).map_err(|e| format!("Не удалось установить ARM64-драйвер WinDivert: {e}"))
    }

    /// Копирует ресурсы из установщика в рабочий каталог.
    pub fn sync_resources(&self) -> Result<(), String> {
        self.ensure_dirs()?;
        let bundled = self.resources.join("engine");
        let installed_ver = self.engine_version();
        let bundled_ver = self.bundled_engine_version();
        let missing = !self.winws().exists() || installed_ver.is_empty();
        if bundled.exists() && (missing || version_cmp(&bundled_ver, &installed_ver).is_gt()) {
            release_driver();
            copy_dir(&bundled, &self.engine)?;
        }

        self.apply_arm64_driver()?;
        self.sync_builtin_lists()?;
        self.ensure_user_lists()?;
        Ok(())
    }
}

fn read_version(p: &Path) -> String {
    fs::read_to_string(p)
        .map(|s| s.trim().trim_start_matches('v').to_string())
        .unwrap_or_default()
}

pub fn copy_dir(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            fs::copy(&from, &to).map_err(|e| format!("Не удалось скопировать {}: {e}", to.display()))?;
        }
    }
    Ok(())
}

/// Выгружает драйвер WinDivert и дожидается полной остановки службы, чтобы его файл можно было заменить.
pub fn release_driver() {
    crate::windivert::Dll::unload_all();
    for svc in ["WinDivert", "WinDivert14"] {
        let _ = hidden_command("sc").args(["stop", svc]).output();
        for _ in 0..30 {
            let Ok(out) = hidden_command("sc").args(["query", svc]).output() else { break };
            let txt = String::from_utf8_lossy(&out.stdout);
            if !out.status.success() || txt.contains("STOPPED") || txt.contains(" 1 ") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

/// Количество доменов (непустых строк без комментариев) в списке.
pub fn count_domains(p: &Path) -> usize {
    fs::read_to_string(p).map(|s| count_domains_text(&s)).unwrap_or(0)
}

pub fn count_domains_text(s: &str) -> usize {
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .count()
}

pub fn first_domains(p: &Path, n: usize) -> Vec<String> {
    fs::read_to_string(p)
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('!') && !l.starts_with('^'))
                .take(n)
                .map(|l| l.to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn test_paths(label: &str) -> (PathBuf, Paths) {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!("zapret2gui-paths-{label}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("root");
        let resources = base.join("resources");
        fs::create_dir_all(&resources).unwrap();
        let p = Paths {
            engine: root.join("engine"),
            lists: root.join("lists"),
            remote: root.join("remote"),
            low: root.join("low"),
            root,
            resources,
            portable: true,
        };
        p.ensure_dirs().unwrap();
        (base, p)
    }

    #[test]
    fn sync_builtin_lists_falls_back_to_resources_when_remote_incomplete() {
        let (base, p) = test_paths("remote-fallback");
        fs::create_dir_all(p.resources.join("lists")).unwrap();
        fs::write(p.resources.join("presets.json"), r#"{"version": 1}"#).unwrap();
        fs::write(p.resources.join("lists").join("youtube.txt"), "youtube.com\n").unwrap();
        fs::write(p.resources.join("lists").join("discord.txt"), "discord.com\n").unwrap();

        fs::create_dir_all(p.remote.join("lists")).unwrap();
        fs::write(p.remote.join("presets.json"), r#"{"version": 2}"#).unwrap();
        // remote содержит только discord.txt, youtube.txt отсутствует.
        fs::write(p.remote.join("lists").join("discord.txt"), "discord.gg\n").unwrap();

        p.sync_builtin_lists().unwrap();
        assert_eq!(fs::read_to_string(p.lists.join("youtube.txt")).unwrap(), "youtube.com\n");
        assert_eq!(fs::read_to_string(p.lists.join("discord.txt")).unwrap(), "discord.gg\n");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sync_builtin_lists_falls_back_to_embedded_when_files_missing() {
        let (base, p) = test_paths("embedded-fallback");
        p.sync_builtin_lists().unwrap();
        assert!(count_domains(&p.lists.join("youtube.txt")) > 0);
        assert!(count_domains(&p.lists.join("discord.txt")) > 0);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn ensure_lists_recreates_deleted_lists_and_user_files() {
        let (base, p) = test_paths("ensure-lists");
        fs::remove_dir_all(&p.lists).unwrap();
        p.ensure_lists().unwrap();
        assert!(p.lists.join("youtube.txt").exists());
        assert!(p.lists.join("discord.txt").exists());
        assert!(p.lists.join("user.txt").exists());
        assert!(p.lists.join("exclude.txt").exists());
        assert!(p.auto_list().exists());
        let _ = fs::remove_dir_all(&base);
    }
}
