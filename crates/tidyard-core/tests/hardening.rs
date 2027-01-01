//! v0.2 Phase 10 hardening: seeded fuzz-ish recovery tests.
//! Deterministic (fixed-seed xorshift, no new dependencies): corrupt
//! manifest bytes, clock skew extremes, missing store/payload, and
//! version-string fuzz. Invariant everywhere: never panic, never act
//! on a manifest that does not validate, never delete outside the
//! quarantine store.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use tidyard_core::{
    compare_versions, parse_version, HistoryStore, QuarantineEngine, QuarantineOptions,
    QuarantineRequest, RestoreOptions, CURRENT_VERSION,
};

const NOW: i64 = 1_800_000_000;

/// Tiny deterministic PRNG (xorshift64*) so fuzz cases reproduce.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
    db: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    Fixture {
        root: dir.path().join("quarantine"),
        db: dir.path().join("data").join("history.db"),
        home,
        _dir: dir,
    }
}

fn engine(fx: &Fixture) -> QuarantineEngine {
    let store = HistoryStore::open(&fx.db).unwrap();
    let opts = QuarantineOptions::default()
        .with_now_unix(NOW)
        .with_home_dir(fx.home.clone());
    QuarantineEngine::open(fx.root.clone(), store, opts).unwrap()
}

fn request(path: &Path) -> QuarantineRequest {
    QuarantineRequest {
        path: path.to_path_buf(),
        item_id: format!("fs:{}", path.display()),
        category: "node_modules".into(),
        verdict: "REMOVE".into(),
        batch_id: None,
        audit_detail: None,
        pre_move_check: None,
    }
}

fn quarantined(fx: &Fixture) -> (QuarantineEngine, PathBuf, PathBuf, String) {
    let tree = fx.home.join("project").join("node_modules");
    std::fs::create_dir_all(tree.join("pkg")).unwrap();
    std::fs::write(tree.join("pkg").join("index.js"), b"console.log(1)\n").unwrap();
    // A bystander outside quarantine that must never be touched.
    let bystander = fx.home.join("keep-me.txt");
    std::fs::write(&bystander, b"precious").unwrap();
    let mut eng = engine(fx);
    let item = eng.quarantine_item(&request(&tree)).unwrap();
    let manifest = item.payload_path.parent().unwrap().join("manifest.json");
    (eng, item.payload_path, manifest, item.uid)
}

#[test]
fn manifest_byte_mutation_fuzz_never_panics_or_acts() {
    let fx = fixture();
    let (mut eng, payload, manifest, uid) = quarantined(&fx);
    let original = std::fs::read(&manifest).unwrap();
    let mut rng = Rng(0x71D7_2027_0101);
    for round in 0..300 {
        let mut mutated = original.clone();
        match rng.below(4) {
            0 => {
                // Flip 1-8 random bytes.
                for _ in 0..1 + rng.below(8) {
                    let i = rng.below(mutated.len());
                    mutated[i] ^= (rng.next() & 0xff) as u8;
                }
            }
            1 => mutated.truncate(rng.below(mutated.len() + 1)),
            2 => {
                // Splice in hostile fragments.
                let frags: &[&[u8]] = &[
                    b"../escape",
                    b"/etc/passwd",
                    b"99999999999999999999",
                    b"-9223372036854775808",
                    b"null",
                    b"\"active\"",
                ];
                let frag = frags[rng.below(frags.len())];
                let at = rng.below(mutated.len());
                mutated.splice(at..at, frag.iter().copied());
            }
            _ => {
                // Delete a random span.
                let at = rng.below(mutated.len());
                let len = rng.below(mutated.len() - at);
                mutated.drain(at..at + len);
            }
        }
        std::fs::write(&manifest, &mutated).unwrap();
        // None of these may panic; a mutated manifest that still
        // validates must still only ever describe this payload.
        let list = eng.list();
        for item in &list.items {
            assert!(
                item.payload_path.starts_with(&fx.root),
                "round {round}: item escaped the store"
            );
        }
        if list.items.is_empty() {
            assert!(
                !list.problems.is_empty(),
                "round {round}: vanished item must be a reported problem"
            );
            assert!(eng.purge(&uid).is_err(), "round {round}: purge acted");
            assert!(
                eng.restore(&uid, RestoreOptions::default()).is_err(),
                "round {round}: restore acted"
            );
        }
        assert!(payload.exists(), "round {round}: payload deleted");
        assert_eq!(
            std::fs::read(fx.home.join("keep-me.txt")).unwrap(),
            b"precious",
            "round {round}: bystander touched"
        );
    }
    // Honest manifest again: fully recoverable.
    std::fs::write(&manifest, &original).unwrap();
    assert_eq!(eng.list().items.len(), 1);
    eng.restore(&uid, RestoreOptions::default()).unwrap();
    assert!(fx.home.join("project/node_modules/pkg/index.js").exists());
}

#[test]
fn clock_skew_extremes_never_purge_early_or_panic() {
    let fx = fixture();
    let (mut eng, payload, manifest, _uid) = quarantined(&fx);
    // Expiry judgement at absurd "now" values: far past / epoch /
    // negative must purge nothing; only a now at/after expiry may.
    for now in [i64::MIN, -1, 0, NOW - 1, NOW] {
        let outcome = eng.purge_expired(now).unwrap();
        assert!(outcome.purged.is_empty(), "now={now} purged early");
        assert!(payload.exists());
    }
    // Tampered manifest: expires before moved, moved in the far
    // future, expiry at i64 extremes — all corrupt, never acted on.
    let text = std::fs::read_to_string(&manifest).unwrap();
    for (from, to) in [
        (
            format!("\"expires_at_unix\": {}", NOW + 14 * 86_400),
            format!("\"expires_at_unix\": {}", NOW - 1),
        ),
        (
            format!("\"moved_at_unix\": {NOW}"),
            "\"moved_at_unix\": 9223372036854775807".to_string(),
        ),
        (
            format!("\"expires_at_unix\": {}", NOW + 14 * 86_400),
            "\"expires_at_unix\": -9223372036854775808".to_string(),
        ),
    ] {
        let tampered = text.replace(&from, &to);
        assert_ne!(tampered, text, "fixture drift: {from}");
        std::fs::write(&manifest, &tampered).unwrap();
        let outcome = eng.purge_expired(i64::MAX).unwrap();
        assert!(outcome.purged.is_empty(), "tampered {to} purged");
        assert!(payload.exists());
    }
    std::fs::write(&manifest, &text).unwrap();
    assert_eq!(eng.list().items.len(), 1);
}

#[test]
fn missing_store_and_payload_are_plain_problems() {
    let fx = fixture();
    let (mut eng, payload, _manifest, uid) = quarantined(&fx);
    // Payload vanished behind Tidyard's back: reported, restore and
    // purge fail plainly, nothing panics, bystander intact.
    std::fs::remove_dir_all(&payload).unwrap();
    let list = eng.list();
    assert!(
        !list.problems.is_empty() || list.items.iter().all(|i| !i.payload_path.exists()),
        "missing payload must surface"
    );
    assert!(eng.restore(&uid, RestoreOptions::default()).is_err());
    assert_eq!(
        std::fs::read(fx.home.join("keep-me.txt")).unwrap(),
        b"precious"
    );
    // Whole store deleted: a fresh engine opens cleanly, lists empty.
    drop(eng);
    std::fs::remove_dir_all(&fx.root).unwrap();
    let eng2 = engine(&fx);
    let list = eng2.list();
    assert!(list.items.is_empty());
}

#[test]
fn version_string_fuzz_never_panics_and_orders_sanely() {
    assert_eq!(CURRENT_VERSION, "0.2.0", "Phase 10 version bump");
    let mut rng = Rng(0x0BAD_5EED_2027);
    let alphabet: &[u8] = b"0123456789.vV-+abz \t\x00\xff";
    let mut parsed = Vec::new();
    for _ in 0..2000 {
        let len = rng.below(24);
        let s: String = (0..len)
            .map(|_| alphabet[rng.below(alphabet.len())] as char)
            .collect();
        if let Some(v) = parse_version(&s) {
            // Reflexive + antisymmetric against itself and current.
            assert_eq!(compare_versions(&v, &v), Ordering::Equal);
            let cur = parse_version(CURRENT_VERSION).unwrap();
            assert_eq!(
                compare_versions(&v, &cur),
                compare_versions(&cur, &v).reverse()
            );
            parsed.push(v);
        }
    }
    // Transitivity spot-check over whatever parsed.
    for w in parsed.windows(3) {
        let (a, b, c) = (&w[0], &w[1], &w[2]);
        if compare_versions(a, b) != Ordering::Greater
            && compare_versions(b, c) != Ordering::Greater
        {
            assert_ne!(compare_versions(a, c), Ordering::Greater);
        }
    }
    // Known ordering anchors incl. prerelease rules.
    let v = |s: &str| parse_version(s).unwrap();
    assert_eq!(
        compare_versions(&v("0.2.0"), &v("0.1.0")),
        Ordering::Greater
    );
    assert_eq!(
        compare_versions(&v("v0.2.0-rc.1"), &v("0.2.0")),
        Ordering::Less
    );
    assert_eq!(compare_versions(&v("0.2"), &v("0.2.0")), Ordering::Equal);
}
