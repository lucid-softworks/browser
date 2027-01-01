//! Index installed single-face fonts by their names, independent of file names.
//! Keep only metadata until layout actually requests a family.
use super::SystemFont;
use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use swash::{FontRef, StringId, Style};

struct LocalFace {
    path: PathBuf,
    rank: (bool, bool, u16),
    loaded: OnceLock<Option<SystemFont>>,
}

impl LocalFace {
    fn load(&self) -> Option<&SystemFont> {
        self.loaded
            .get_or_init(|| SystemFont::from_bytes(fs::read(&self.path).ok()?))
            .as_ref()
    }
}

type Families = HashMap<String, LocalFace>;

pub(super) fn lookup(name: &str) -> Option<&'static SystemFont> {
    static FAMILIES: OnceLock<Families> = OnceLock::new();
    let families = FAMILIES.get_or_init(|| {
        let mut families = Families::new();
        for dir in directories() {
            index_directory(&dir, &mut families);
        }
        families
    });
    if name.is_ascii() {
        families.get(name)?.load()
    } else {
        families.get(&name.to_lowercase())?.load()
    }
}

fn directories() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let base = |key| {
        env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    if cfg!(windows) {
        if let Some(local) = base("LOCALAPPDATA") {
            dirs.push(local.join("Microsoft/Windows/Fonts"));
        }
        if let Some(root) = base("WINDIR") {
            dirs.push(root.join("Fonts"));
        }
    } else if cfg!(target_os = "macos") {
        if let Some(home) = base("HOME") {
            dirs.push(home.join("Library/Fonts"));
        }
        dirs.extend(["/Library/Fonts".into(), "/System/Library/Fonts".into()]);
    } else {
        let home = base("HOME");
        if let Some(data) =
            base("XDG_DATA_HOME").or_else(|| home.as_ref().map(|p| p.join(".local/share")))
        {
            dirs.push(data.join("fonts"));
        }
        if let Some(home) = home {
            dirs.push(home.join(".fonts"));
        }
        let data_dirs = env::var_os("XDG_DATA_DIRS")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        dirs.extend(
            env::split_paths(&data_dirs)
                .filter(|p| p.is_absolute())
                .map(|p| p.join("fonts")),
        );
    }
    dirs
}

fn index_directory(dir: &Path, families: &mut Families) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // Do not recurse through directory symlinks.
        if entry.file_type().is_ok_and(|ty| ty.is_dir()) {
            index_directory(&path, families);
            continue;
        }
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ttf") || ext.eq_ignore_ascii_case("otf"))
            || !path.is_file()
        {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else { continue };
        let Some(face) = FontRef::from_index(&bytes, 0) else {
            continue;
        };
        // Prefer a normal face for families with multiple styles on disk.
        let attrs = face.attributes();
        let rank = (
            attrs.stretch() != swash::Stretch::NORMAL,
            attrs.style() != Style::Normal,
            attrs.weight().0.abs_diff(400),
        );
        for name in face
            .localized_strings()
            .filter(|s| matches!(s.id(), StringId::Family | StringId::TypographicFamily))
        {
            let name = name.to_string().to_lowercase();
            if !name.is_empty() && families.get(&name).is_none_or(|f| rank < f.rank) {
                families.insert(
                    name,
                    LocalFace {
                        path: path.clone(),
                        rank,
                        loaded: OnceLock::new(),
                    },
                );
            }
        }
    }
}

#[test]
fn indexes_family_metadata_and_loads_only_on_demand() {
    let mut families = Families::new();
    index_directory(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/noto-myanmar"),
        &mut families,
    );
    let face = &families["noto sans myanmar"];
    assert!(face.loaded.get().is_none());
    assert!(face.load().is_some());
}
