//! Locate the two files required for the game profile without crawling drives or contacting Steam.

use std::path::{Path, PathBuf};

/// An install a host can find without being told where it is.
///
/// Checks `KAHLUA_PZ_GAME_DIR`, the usual Steam install folders, then libraries listed by Steam in
/// `libraryfolders.vdf`. Only a folder holding both `stdlib.lua` and `projectzomboid.jar` counts.
pub fn find_game_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("KAHLUA_PZ_GAME_DIR")
        .map(PathBuf::from)
        .filter(|p| is_game(p))
    {
        return Some(dir);
    }
    let mut steam_roots = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for relative in [
            ".local/share/Steam",
            ".steam/steam",
            "Library/Application Support/Steam",
        ] {
            let steam = home.join(relative);
            if let Some(dir) = game_folders(&steam).into_iter().find(|p| is_game(p)) {
                return Some(dir);
            }
            steam_roots.push(steam);
        }
    }
    #[cfg(windows)]
    for steam in ["C:/Program Files (x86)/Steam", "C:/Program Files/Steam"].map(PathBuf::from) {
        // The Windows default has always used the flat install directory.
        let dir = steam.join(GAME);
        if is_game(&dir) {
            return Some(dir);
        }
        steam_roots.push(steam);
    }
    // Read optional metadata only after all the original candidates have been checked.
    for steam in steam_roots {
        // Some clients keep a copy in config/. A valid primary is authoritative, even when empty:
        // a stale copy may still name libraries the user has since removed.
        let libraries = ["steamapps", "config"].into_iter().find_map(|folder| {
            let manifest = steam.join(folder).join("libraryfolders.vdf");
            if !manifest.is_file() {
                return None;
            }
            registered_libraries(&std::fs::read_to_string(manifest).ok()?)
        });
        let Some(libraries) = libraries else { continue };
        if let Some(dir) = libraries.iter().flat_map(|lib| game_folders(lib)).find(|p| is_game(p)) {
            return Some(dir);
        }
    }
    None
}

const GAME: &str = "steamapps/common/ProjectZomboid";

fn game_folders(library: &Path) -> [PathBuf; 2] {
    let flat = library.join(GAME);
    [flat.join("projectzomboid"), flat]
}

fn is_game(dir: &Path) -> bool {
    dir.join("stdlib.lua").is_file() && dir.join("projectzomboid.jar").is_file()
}

enum Scope {
    Root,
    Library,
    Other,
}

/// Read only direct path fields belonging to numbered library records (or their older string form).
/// The rest, notably nested app records, is not a source of paths. Discard the whole file on malformed input.
fn registered_libraries(text: &str) -> Option<Vec<PathBuf>> {
    let mut input = text.trim_start_matches('\u{feff}');
    let Token::Word(name) = next_token(&mut input)? else {
        return None;
    };
    if !name.eq_ignore_ascii_case("libraryfolders") || !matches!(next_token(&mut input)?, Token::Open) {
        return None;
    }
    let mut scopes = vec![Scope::Root];
    let mut paths = Vec::new();
    while let Some(scope) = scopes.last() {
        let key = match next_token(&mut input)? {
            Token::Close => {
                scopes.pop();
                continue;
            }
            Token::Word(key) => key,
            Token::Open => return None,
        };
        let numbered = matches!(scope, Scope::Root) && !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit());
        match next_token(&mut input)? {
            Token::Open => scopes.push(if numbered { Scope::Library } else { Scope::Other }),
            Token::Word(value) => {
                if numbered || (matches!(scope, Scope::Library) && key.eq_ignore_ascii_case("path")) {
                    let path = PathBuf::from(value);
                    if path.is_absolute() {
                        paths.push(path);
                    }
                }
            }
            Token::Close => return None,
        }
    }
    skip_trivia(input).is_empty().then_some(paths)
}

enum Token {
    Open,
    Close,
    Word(String),
}

fn skip_trivia(mut input: &str) -> &str {
    loop {
        input = input.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if !input.starts_with("//") {
            return input;
        }
        input = input.split_once('\n').map_or("", |(_, rest)| rest);
    }
}

/// Steam writes quoted keys/values. Decode escaped backslashes and quotes without interpreting
/// other backslash sequences as whitespace in a filesystem path.
fn next_token(input: &mut &str) -> Option<Token> {
    let mut chars = skip_trivia(input).chars();
    let token = match chars.next()? {
        '{' => Token::Open,
        '}' => Token::Close,
        '"' => {
            let mut word = String::new();
            loop {
                match chars.next()? {
                    '"' => break,
                    '\\' if chars.as_str().starts_with(['\\', '"']) => word.push(chars.next()?),
                    ch => word.push(ch),
                }
            }
            Token::Word(word)
        }
        _ => return None,
    };
    *input = chars.as_str();
    Some(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_numbered_libraries_not_metadata_or_app_fields() {
        let vdf = r#"
            // Steam has used both capitalizations of this key.
            "LibraryFolders" {
                "0" { "apps" { "path" "/not-a-library" } "label" "/not-one-either" }
                "1" { "Path" "/a library" }
                "legacy_info" { "path" "/unrelated" }
                "2" "/older library"
                "3" { "path" "relative" }
            } // end
        "#;
        let paths = registered_libraries(vdf).unwrap();
        #[cfg(unix)]
        assert_eq!(paths, [PathBuf::from("/a library"), PathBuf::from("/older library")]);
        #[cfg(windows)]
        assert!(paths.is_empty(), "a rooted but driveless path is not absolute");
    }

    #[test]
    fn decodes_quoted_paths_and_rejects_incomplete_files() {
        let mut input = r#""C:\\Steam Library\\folder\"name" "#;
        let Some(Token::Word(value)) = next_token(&mut input) else {
            panic!("quoted string")
        };
        assert_eq!(value, r#"C:\Steam Library\folder"name"#);
        for malformed in [
            r#""libraryfolders" {"1" { "path" "/looks-legit" }"#,
            r#""libraryfolders" {"1" { "path" } }"#,
            r#""libraryfolders" {"1" "/unterminated }"#,
            r#""libraryfolders" {} "trailing"#,
        ] {
            assert!(registered_libraries(malformed).is_none(), "{malformed}");
        }
    }
}
