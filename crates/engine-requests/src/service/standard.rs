//! "Standard" of the request window: which quality profile and folder a request gets when nobody
//! chose one. Sending (`Requests::send`) and the window ask the same functions, so the window can
//! not promise something else than what goes out.

use super::*;

/// What a request takes to `svc`: its own choice (a rule fills it when the request is made), for
/// anime the anime choice of the connection, else the saved one. `None` = the first one Radarr or
/// Sonarr lists.
pub(super) fn choice(
    svc: &ArrService,
    anime: bool,
    profile: Option<i64>,
    root: Option<String>,
) -> (Option<i64>, Option<String>) {
    let ex = &svc.extras;
    let profile = profile
        .or(if anime { ex.anime_profile_id } else { None })
        .or(svc.profile_id);
    let root = root
        .or_else(|| anime.then(|| ex.anime_root_folder.clone()).flatten())
        .or_else(|| svc.root_folder.clone());
    (profile, root)
}

/// The language profile (old Sonarr only) of a request without a choice of its own.
pub(super) fn language(svc: &ArrService, anime: bool) -> Option<i64> {
    let ex = &svc.extras;
    if anime {
        ex.anime_language_profile_id.or(ex.language_profile_id)
    } else {
        ex.language_profile_id
    }
}

/// Does `svc` take this request as anime?
pub(super) fn is_anime(r: &Request, svc: &ArrService) -> bool {
    r.kind == RequestKind::Tv
        && r.series_type
            .as_deref()
            .or(svc.series_type.as_deref())
            .is_some_and(|t| t == "anime")
}

/// Writes the outcome of [`choice`] at the connection. What it does not list (any more) is not named.
fn name_it(o: &mut ArrOptions, (profile, root): (Option<i64>, Option<String>)) {
    let profile = profile.or_else(|| o.profiles.first().map(|p| p.id));
    let root = root.or_else(|| o.root_folders.first().map(|f| f.path.clone()));
    o.standard_profile_id = profile.filter(|p| o.profiles.iter().any(|x| x.id == *p));
    o.standard_root_folder = root.filter(|p| o.root_folders.iter().any(|x| x.path == *p));
}

impl Requests {
    /// [`Requests::arr_options`] for a request that is there already. The rules and the anime mark
    /// were written into it when it was made, so nothing is looked up. A manager may approve it to
    /// any connection of its kind: each says what the request gets there without another choice.
    /// `target` marks the one it goes to by itself. A request nobody knows leaves the plain list.
    pub async fn arr_options_of(&self, a: &Actor, id: Id) -> Result<Vec<ArrOptions>> {
        let mut out = self.arr_options(a).await?;
        let r = match self.visible(a, id) {
            Err(EngineError::NotFound) => return Ok(out),
            r => r?,
        };
        let target = self.pick_service(&r)?.map(|s| s.id);
        for svc in self.c.arr.list()? {
            if svc.kind.request_kind() != r.kind || svc.is_4k != r.is_4k {
                continue;
            }
            let id = svc.id.to_string();
            let Some(o) = out.iter_mut().find(|o| o.id == id) else {
                continue;
            };
            o.target = target == Some(svc.id);
            if !o.reachable {
                continue;
            }
            let anime = is_anime(&r, &svc);
            name_it(o, choice(&svc, anime, r.profile_id, r.root_folder.clone()));
            o.standard_language_profile_id = r
                .language_profile_id
                .or_else(|| language(&svc, anime))
                .filter(|l| o.language_profiles.iter().any(|x| x.id == *l));
        }
        Ok(out)
    }

    /// [`Requests::arr_options`], and on the connection a request of this title goes to also what it
    /// gets there without a choice. What cannot be known stays empty: TMDB does not answer (a rule or
    /// the anime profile may apply), the service does not, or it does not have the profile any more.
    pub async fn arr_options_for(
        &self,
        a: &Actor,
        kind: RequestKind,
        tmdb_id: i64,
    ) -> Result<Vec<ArrOptions>> {
        let mut out = self.arr_options(a).await?;
        let Ok(d) = self.title(kind, tmdb_id).await else {
            return Ok(out);
        };
        let rules = self.overrides()?;
        let services = self.c.arr.list()?;
        for is_4k in [false, true] {
            // The same pick as `pick_service` for a request that was not sent yet.
            let fits = |s: &&ArrService| s.kind.request_kind() == kind && s.is_4k == is_4k;
            let Some(svc) = services
                .iter()
                .filter(fits)
                .find(|s| s.is_default)
                .or_else(|| services.iter().find(fits))
            else {
                continue;
            };
            let id = svc.id.to_string();
            let Some(o) = out.iter_mut().find(|o| o.id == id && o.reachable) else {
                continue;
            };
            let (mut profile, mut root, mut tags) = (None, None, Vec::new());
            overrides::apply(
                &rules,
                a.id,
                (kind, is_4k),
                &d.facts,
                &mut profile,
                &mut root,
                &mut tags,
            );
            let anime =
                kind == RequestKind::Tv && (d.anime || svc.series_type.as_deref() == Some("anime"));
            name_it(o, choice(svc, anime, profile, root));
        }
        Ok(out)
    }
}
