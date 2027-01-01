//! Kill-switch env test, isolated in its own binary because it
//! mutates process env (`TIDYARD_NO_CLEAN`).

use tidyard_core::{
    HistoryStore, QuarantineEngine, QuarantineError, QuarantineOptions, QuarantineRequest,
};

#[test]
fn tidyard_no_clean_env_disables_reclaim() {
    let dir = tempfile::tempdir().unwrap();
    let item = dir.path().join("cache");
    std::fs::create_dir_all(&item).unwrap();
    std::fs::write(item.join("x"), b"x").unwrap();

    std::env::set_var("TIDYARD_NO_CLEAN", "1");
    let store = HistoryStore::open(&dir.path().join("history.db")).unwrap();
    let mut eng = QuarantineEngine::open(
        dir.path().join("quarantine"),
        store,
        QuarantineOptions::default(),
    )
    .unwrap();
    let err = eng
        .quarantine_item(&QuarantineRequest::new(item.clone()))
        .unwrap_err();
    std::env::remove_var("TIDYARD_NO_CLEAN");
    assert!(matches!(err, QuarantineError::Disabled), "{err}");
    assert!(item.exists(), "nothing moved while kill switch is on");

    // M9: set-but-empty also disables (design: "set (any value
    // except 0/false/no)"); explicit "0" does not.
    for (value, disabled) in [("", true), ("0", false), ("false", false)] {
        std::env::set_var("TIDYARD_NO_CLEAN", value);
        let store = HistoryStore::open(&dir.path().join("history.db")).unwrap();
        let mut eng = QuarantineEngine::open(
            dir.path().join("quarantine"),
            store,
            QuarantineOptions::default(),
        )
        .unwrap();
        let result = eng.quarantine_item(&QuarantineRequest::new(item.clone()));
        std::env::remove_var("TIDYARD_NO_CLEAN");
        if disabled {
            assert!(
                matches!(result.unwrap_err(), QuarantineError::Disabled),
                "value {value:?} must disable"
            );
            assert!(item.exists());
        } else {
            let quarantined = result.unwrap();
            eng.restore(&quarantined.uid, Default::default()).unwrap();
            assert!(item.exists());
        }
    }

    // M9: non-UTF-8 value disables (fail-safe).
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::env::set_var(
            "TIDYARD_NO_CLEAN",
            std::ffi::OsStr::from_bytes(&[0xff, 0xfe]),
        );
        let store = HistoryStore::open(&dir.path().join("history.db")).unwrap();
        let mut eng = QuarantineEngine::open(
            dir.path().join("quarantine"),
            store,
            QuarantineOptions::default(),
        )
        .unwrap();
        let err = eng
            .quarantine_item(&QuarantineRequest::new(item.clone()))
            .unwrap_err();
        std::env::remove_var("TIDYARD_NO_CLEAN");
        assert!(matches!(err, QuarantineError::Disabled), "{err}");
        assert!(item.exists());
    }
}
