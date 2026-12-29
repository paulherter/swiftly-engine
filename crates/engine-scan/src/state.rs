//! The legal transitions of `ScanState`, in one place.

use engine_domain::ScanState;

/// Whether a scan may move from `from` to `to`. Staying in the same state (a progress update)
/// is always fine; any state may fail.
pub fn legal(from: &ScanState, to: &ScanState) -> bool {
    use ScanState::*;
    if std::mem::discriminant(from) == std::mem::discriminant(to) {
        return true;
    }
    if matches!(to, Failed { .. }) {
        return !from.is_terminal() || matches!(from, Idle);
    }
    match from {
        Idle | Done { .. } | Failed { .. } | Offline => matches!(to, Checking),
        Checking => matches!(to, Walking { .. } | Offline),
        Walking { .. } => matches!(to, Parsing { .. } | Offline | Reconciling),
        Parsing { .. } => matches!(to, Probing { .. } | Reconciling),
        Probing { .. } => matches!(to, Reconciling),
        Reconciling => matches!(to, Done { .. }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_domain::ScanStats;

    #[test]
    fn happy_path_and_aborts() {
        let path = [
            ScanState::Idle,
            ScanState::Checking,
            ScanState::Walking { dirs_seen: 1 },
            ScanState::Parsing { done: 0, total: 5 },
            ScanState::Probing { done: 0, total: 5 },
            ScanState::Reconciling,
            ScanState::Done {
                stats: ScanStats::default(),
            },
        ];
        for w in path.windows(2) {
            assert!(legal(&w[0], &w[1]), "{:?} -> {:?}", w[0], w[1]);
        }
        assert!(legal(&ScanState::Checking, &ScanState::Offline));
        assert!(legal(
            &ScanState::Probing { done: 1, total: 2 },
            &ScanState::Failed { reason: "x".into() }
        ));
        assert!(!legal(&ScanState::Reconciling, &ScanState::Checking));
        assert!(!legal(&ScanState::Offline, &ScanState::Reconciling));
        assert!(!legal(
            &ScanState::Done {
                stats: ScanStats::default()
            },
            &ScanState::Probing { done: 0, total: 0 }
        ));
    }
}
