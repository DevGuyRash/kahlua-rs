use std::path::{Component, Path, PathBuf};

/// `require(name)` resolved against ordered roots: the first `<root>/<name>.lua` that is a file.
///
/// A name uses slashes, as the scripts in a Project Zomboid mod's `media/lua` folders refer to each other
/// (`require "TimedActions/ISBaseTimedAction"`), and `.lua` is appended. Roots are searched in the order they
/// were given, so a mod folder placed before the game's own folders shadows a module of the same name.
///
/// ## Verified
///
/// What this type does is covered by its own tests: slash names, `.lua` appended, root order, a name that is
/// already a file in no root, and a name that would leave its root (`..`, a leading `/`), which never resolves.
///
/// ## Assumed, and why it cannot be observed here
///
/// The game installs its own `require` from Java before any mod runs; a bare Kahlua built from the install has
/// no `require` at all (`tests/parity/globals.lua` records that: `want require` is absent in both references).
/// So these rules come from the layout of the install rather than from the game's behaviour, and a host that
/// knows better replaces the resolver:
///
/// - a module is named by its path below a `media/lua/{client,shared,server}` folder, without `.lua`;
/// - a name resolves once and is then cached, so requiring it again returns the same value;
/// - case matters exactly as much as the file system's does, which on Linux means it matters.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Require {
    roots: Vec<PathBuf>,
}

impl Require {
    pub fn new(roots: impl IntoIterator<Item = impl Into<PathBuf>>) -> Self {
        Self {
            roots: roots.into_iter().map(Into::into).collect(),
        }
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Appends a root to search after the ones already there.
    pub fn push_root(&mut self, root: impl Into<PathBuf>) {
        self.roots.push(root.into());
    }

    /// The file a name resolves to, or `None` when no root holds it.
    pub fn resolve(&self, name: &str) -> Option<PathBuf> {
        let relative = Self::relative(name)?;
        self.roots
            .iter()
            .map(|root| root.join(&relative))
            .find(|candidate| candidate.is_file())
    }

    /// Every candidate path, in root order, whether or not it exists. For a host that reports what it looked for.
    pub fn candidates(&self, name: &str) -> Vec<PathBuf> {
        match Self::relative(name) {
            Some(relative) => self.roots.iter().map(|root| root.join(&relative)).collect(),
            None => Vec::new(),
        }
    }

    /// `<name>.lua` as a path below a root, or `None` for a name that would not stay below one: an absolute
    /// name, a name with a `..` step, or an empty name.
    fn relative(name: &str) -> Option<PathBuf> {
        if name.is_empty() || name.ends_with('/') {
            return None;
        }
        let path = PathBuf::from(format!("{name}.lua"));
        let mut relative = PathBuf::new();
        for component in path.components() {
            match component {
                Component::Normal(part) => relative.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        if relative.as_os_str().is_empty() {
            None
        } else {
            Some(relative)
        }
    }
}

impl From<&[PathBuf]> for Require {
    fn from(roots: &[PathBuf]) -> Self {
        Self::new(roots.to_vec())
    }
}

/// The folders a Project Zomboid install loads its own Lua from, in the order the game loads them.
///
/// Read from the install's layout, not from its code: `<game_dir>/media/lua/{shared,client,server}`. Only the
/// folders that exist are returned, so an install without one of them yields the rest.
pub fn game_roots(game_dir: &Path) -> Vec<PathBuf> {
    let lua = game_dir.join("media").join("lua");
    ["shared", "client", "server"]
        .iter()
        .map(|folder| lua.join(folder))
        .filter(|path| path.is_dir())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, name: &str) {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("make the folders");
        std::fs::write(path, "return 1").expect("write the module");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kahlua-pz-require-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("make the scratch folder");
        dir
    }

    #[test]
    fn a_slash_name_resolves_against_the_first_root_that_holds_it() {
        let dir = scratch("order");
        let (first, second) = (dir.join("first"), dir.join("second"));
        write(&first, "Only/First.lua");
        write(&second, "Only/First.lua");
        write(&second, "Only/Second.lua");
        let require = Require::new([first.clone(), second.clone()]);
        assert_eq!(require.resolve("Only/First"), Some(first.join("Only/First.lua")));
        assert_eq!(require.resolve("Only/Second"), Some(second.join("Only/Second.lua")));
        assert_eq!(require.resolve("Only/Third"), None);
        assert_eq!(require.roots(), [first, second]);
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn a_name_that_would_leave_its_root_never_resolves() {
        let dir = scratch("escape");
        write(&dir, "inside.lua");
        write(&dir, "deep/inside.lua");
        let require = Require::new([dir.join("deep")]);
        assert_eq!(require.resolve("inside"), Some(dir.join("deep/inside.lua")));
        for name in ["../inside", "/inside", "deep/../../inside", ""] {
            assert_eq!(require.resolve(name), None, "{name}");
            assert!(require.candidates(name).is_empty(), "{name}");
        }
        assert_eq!(require.resolve("./inside"), Some(dir.join("deep/inside.lua")));
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn candidates_are_every_root_in_order_whether_or_not_they_exist() {
        let require = Require::new(["/one", "/two"]);
        assert_eq!(
            require.candidates("Deep/Name"),
            [PathBuf::from("/one/Deep/Name.lua"), PathBuf::from("/two/Deep/Name.lua")]
        );
    }

    #[test]
    fn a_name_is_a_folder_name_only_when_it_has_no_trailing_slash() {
        assert_eq!(Require::relative("a/b"), Some(PathBuf::from("a/b.lua")));
        assert_eq!(Require::relative("a/"), None);
    }

    #[test]
    fn the_game_roots_are_the_media_lua_folders_that_exist() {
        let dir = scratch("roots");
        std::fs::create_dir_all(dir.join("media/lua/shared")).expect("make shared");
        std::fs::create_dir_all(dir.join("media/lua/client")).expect("make client");
        assert_eq!(
            game_roots(&dir),
            [dir.join("media/lua/shared"), dir.join("media/lua/client")]
        );
        assert!(game_roots(&dir.join("absent")).is_empty());
        std::fs::remove_dir_all(&dir).expect("clean up");
    }
}
