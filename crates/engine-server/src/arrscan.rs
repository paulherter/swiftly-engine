//! `Library/Movies/Updated` and `Library/Series/Updated`: Radarr and Sonarr name the title by
//! its TMDB, IMDb or TVDB id; the folder to scan is found through the stored provider ids.

use std::path::PathBuf;

use engine_db::Store;
use engine_domain::{
    DirRepo, FileKind, ItemKind, ItemQuery, ItemRepo, LibraryRepo, Provider, ProviderRefRepo,
};

/// The folders of the titles that carry this provider id: a movie's own folder, a series'
/// top folder under its library root. Empty when nothing matches (Jellyfin does nothing then).
pub fn folders_for(store: &Store, provider: Provider, external_id: &str) -> Vec<PathBuf> {
    let roots: Vec<PathBuf> = LibraryRepo::list(store)
        .unwrap_or_default()
        .into_iter()
        .flat_map(|l| l.roots)
        .collect();
    let mut out: Vec<PathBuf> = Vec::new();
    for id in ProviderRefRepo::find(store, provider, external_id).unwrap_or_default() {
        let Ok(Some(row)) = ItemRepo::by_id(store, id) else {
            continue;
        };
        let is_series = matches!(row.kind, ItemKind::Series | ItemKind::Season);
        let rows = match row.kind {
            ItemKind::Movie | ItemKind::Video => vec![row],
            ItemKind::Series | ItemKind::Season => {
                let q = ItemQuery {
                    parent: Some(id),
                    recursive: true,
                    kinds: vec![ItemKind::Episode],
                    limit: 1,
                    hide_missing: true,
                    ..ItemQuery::default()
                };
                ItemRepo::query(store, &q)
                    .map(|p| p.items)
                    .unwrap_or_default()
            }
            _ => continue,
        };
        for r in rows {
            for f in r.files.iter().filter(|f| f.kind == FileKind::Video) {
                let Ok(Some(dir)) = DirRepo::get(store, f.dir_id) else {
                    continue;
                };
                let folder = if is_series {
                    series_folder(&dir.path, &roots)
                } else {
                    dir.path
                };
                if !out.contains(&folder) {
                    out.push(folder);
                }
            }
        }
    }
    out
}

/// The first folder below the library root that holds `dir` (the show folder).
fn series_folder(dir: &std::path::Path, roots: &[PathBuf]) -> PathBuf {
    for r in roots {
        if let Ok(rel) = dir.strip_prefix(r)
            && let Some(first) = rel.components().next()
        {
            return r.join(first);
        }
    }
    dir.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::series_folder;
    use std::path::{Path, PathBuf};

    #[test]
    fn series_folder_is_the_show_folder_under_the_root() {
        let roots = vec![PathBuf::from("/media/tv")];
        assert_eq!(
            series_folder(Path::new("/media/tv/Show/Season 1"), &roots),
            Path::new("/media/tv/Show")
        );
        assert_eq!(
            series_folder(Path::new("/media/tv/Show"), &roots),
            Path::new("/media/tv/Show")
        );
        assert_eq!(
            series_folder(Path::new("/other/x"), &roots),
            Path::new("/other/x")
        );
    }
}
