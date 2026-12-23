#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use super::*;
use crate::keystore::KeyStoreError;
use crate::testing::MemoryKeyStore;

const NOW: u64 = 1_000;

struct Node {
    identity: Identity,
    keystore: Arc<MemoryKeyStore>,
    store: TrustStore,
    dir: tempfile::TempDir,
}

impl Node {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let keystore = Arc::new(MemoryKeyStore::new());
        let identity = Identity::load_or_create(&*keystore, dir.path()).unwrap();
        let store = TrustStore::load_or_create(&identity, keystore.clone(), dir.path()).unwrap();
        Self {
            identity,
            keystore,
            store,
            dir,
        }
    }

    fn personal() -> Self {
        Self::new()
    }

    fn key(&self) -> Key {
        let mut k = [0u8; PUBLIC_KEY_LEN];
        k.copy_from_slice(self.identity.public_key());
        k
    }

    fn peer(&self, name: &str) -> PairedPeer {
        PairedPeer {
            public_key: self.key(),
            device_id: self.identity.device_id(),
            name: name.to_owned(),
            platform: Platform::Unknown,
        }
    }

    fn reload(&self) -> TrustStore {
        TrustStore::load_or_create(&self.identity, self.keystore.clone(), self.dir.path()).unwrap()
    }
}

/// Pairs two personal devices directly, both ways.
fn pair(a: &mut Node, a_name: &str, b: &mut Node, b_name: &str) {
    a.store
        .add_paired(
            &b.peer(b_name),
            Platform::Windows,
            DeviceKind::Personal,
            NOW,
        )
        .unwrap();
    b.store
        .add_paired(&a.peer(a_name), Platform::MacOs, DeviceKind::Personal, NOW)
        .unwrap();
}

/// Three devices: `a` is paired with `b` and `c`; `b` and `c` have not met.
fn trio() -> (Node, Node, Node) {
    let mut a = Node::personal();
    let mut b = Node::personal();
    let mut c = Node::personal();
    pair(&mut a, "Mac mini", &mut b, "Phone");
    pair(&mut a, "Mac mini", &mut c, "Tablet");
    (a, b, c)
}

#[test]
fn direct_pairing_grants_everything_and_survives_a_reload() {
    let mut a = Node::personal();
    let b = Node::personal();
    let event = a
        .store
        .add_paired(
            &b.peer("Phone"),
            Platform::Android,
            DeviceKind::Personal,
            NOW,
        )
        .unwrap();
    assert_eq!(
        event,
        DeviceEvent::Paired {
            device: b.identity.device_id()
        }
    );
    assert!(a.store.allows(&b.key(), Permissions::ALL_PERSONAL));

    let reloaded = a.reload();
    assert_eq!(reloaded.devices(), a.store.devices());
    assert_eq!(reloaded.device(&b.key()).unwrap().name, "Phone");
}

#[test]
fn trust_file_is_sealed_and_never_replaced_when_unusable() {
    let mut a = Node::personal();
    let b = Node::personal();
    a.store
        .add_paired(
            &b.peer("Phone"),
            Platform::Android,
            DeviceKind::Personal,
            NOW,
        )
        .unwrap();
    let path = a.dir.path().join(TRUST_FILE);
    let before = fs::read(&path).unwrap();
    assert!(!before.windows(5).any(|w| w == b"Phone"));

    // A different wrapping key, as after a keychain reset.
    let other = Arc::new(MemoryKeyStore::new());
    let error = TrustStore::load_or_create(&a.identity, other, a.dir.path()).unwrap_err();
    assert!(matches!(error, TrustError::Unusable(_)));
    assert_eq!(before, fs::read(&path).unwrap());

    // Tampering is caught too.
    let mut tampered = before;
    let last = tampered.len() - 1;
    tampered[last] ^= 1;
    fs::write(&path, tampered).unwrap();
    assert!(matches!(
        TrustStore::load_or_create(&a.identity, a.keystore.clone(), a.dir.path()),
        Err(TrustError::Unusable(_))
    ));
}

#[test]
fn a_store_from_another_identity_is_refused() {
    let a = Node::personal();
    let stranger = Node::personal();
    let wrong_identity =
        TrustStore::load_or_create(&stranger.identity, a.keystore.clone(), a.dir.path());
    assert!(matches!(wrong_identity, Err(TrustError::Unusable(_))));
}

#[test]
fn adding_introducing_and_revoking_need_the_unlock() {
    let (mut a, b, c) = trio();
    a.keystore.set_unlock_denied(true);

    let d = Node::personal();
    assert!(matches!(
        a.store.add_paired(
            &d.peer("Laptop"),
            Platform::Windows,
            DeviceKind::Personal,
            NOW
        ),
        Err(TrustError::KeyStore(KeyStoreError::Denied))
    ));
    assert!(a.store.device(&d.key()).is_none());
    assert!(matches!(
        a.store.records_for(&b.key(), &a.identity, NOW),
        Err(TrustError::KeyStore(KeyStoreError::Denied))
    ));
    assert!(matches!(
        a.store.revoke(&c.key(), &a.identity, NOW),
        Err(TrustError::KeyStore(KeyStoreError::Denied))
    ));
    assert!(a.store.device(&c.key()).is_some(), "still trusted");
}

/// A viewer reconnects every few seconds on a flaky link. The same set of
/// introductions must not produce a password prompt each time: on the Mac that
/// prompt is modal, and it used to block the TLS handshake (2026-11-01).
#[test]
fn a_reconnecting_viewer_is_not_asked_to_unlock_again() {
    let (mut a, b, _c) = trio();
    // Pairing in the fixture already asked twice; measure from here.
    let before = a.keystore.unlock_count();
    let first = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(a.keystore.unlock_count(), before + 1);

    let second = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    assert!(second.is_empty(), "nothing new to send");
    assert_eq!(
        a.keystore.unlock_count(),
        before + 1,
        "and no second prompt"
    );

    // A new device in the group is news this viewer has not seen.
    let d = Node::personal();
    a.store
        .add_paired(
            &d.peer("Tablet"),
            Platform::Android,
            DeviceKind::Personal,
            NOW,
        )
        .unwrap();
    let after = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    assert_eq!(after.len(), 2, "both other devices are introduced");
    assert_eq!(
        a.keystore.unlock_count(),
        before + 3,
        "one prompt to add, one to introduce"
    );
}

/// The first-user case: a Mac and a PC, nothing else. There is nothing to
/// introduce, so a personal store must never ask for an unlock just to connect.
#[test]
fn a_device_is_never_introduced_to_itself() {
    let mut a = Node::personal();
    let mut b = Node::personal();
    pair(&mut a, "Mac mini", &mut b, "Phone");

    let before = a.keystore.unlock_count();
    let records = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    assert!(records.is_empty(), "no third device to introduce");
    assert_eq!(a.keystore.unlock_count(), before, "and no unlock prompt");
}

/// An unchanged introduction set must not ask again after a host restart: the
/// Windows host called `records_for` on every session and asked for Windows
/// Hello each time because the fingerprint lived only in memory.
#[test]
fn a_restarted_host_does_not_ask_to_unlock_again() {
    let (mut a, b, _c) = trio();
    let before = a.keystore.unlock_count();
    let first = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(a.keystore.unlock_count(), before + 1);

    let mut reloaded = a.reload();
    assert!(!reloaded.has_pending_introductions(&b.key()).unwrap());
    let again = reloaded.records_for(&b.key(), &a.identity, NOW).unwrap();
    assert!(again.is_empty(), "the peer already had this set");
    assert_eq!(
        a.keystore.unlock_count(),
        before + 1,
        "the reload did not ask for the unlock"
    );
}

#[test]
fn when_the_unlock_is_denied_the_reconnect_does_not_prompt_again() {
    let (mut a, b, _c) = trio();
    let before = a.keystore.unlock_count();
    a.keystore.set_unlock_denied(true);
    let first = a.store.records_for(&b.key(), &a.identity, NOW);
    assert!(first.is_err(), "unlock denied");
    assert_eq!(a.keystore.unlock_count(), before + 1);

    // Reconnect: must not prompt again
    a.keystore.set_unlock_denied(false);
    let second = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    assert!(second.is_empty(), "nothing sent on retry after cancel");
    assert_eq!(
        a.keystore.unlock_count(),
        before + 1,
        "and no second prompt"
    );
}

#[test]
fn introduced_device_inherits_the_introducers_permissions_with_a_notice() {
    let (mut a, mut b, c) = trio();
    // B only lets A view it, so C should get view only.
    b.store
        .set_permissions(&a.key(), Permissions::VIEW)
        .unwrap();
    let records = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    assert_eq!(records.len(), 1, "only C; B is the recipient");
    let event = b.store.apply_record(&records[0], NOW).unwrap().unwrap();
    assert_eq!(
        event,
        DeviceEvent::Introduced {
            device: c.identity.device_id(),
            introduced_by: a.identity.device_id()
        }
    );
    let added = b.store.device(&c.key()).unwrap();
    assert_eq!(added.permissions, Permissions::VIEW);
    assert_eq!(added.introduced_by, Some(a.key()));
    assert_eq!(added.name, "Tablet");
}

#[test]
fn records_from_untrusted_signers_or_altered_records_are_refused() {
    let (mut a, mut b, _c) = trio();
    let stranger = Node::personal();
    let subject = Node::personal();
    let forged = SignedRecord::sign(
        &stranger.identity,
        1,
        NOW,
        RecordBody::Introduction {
            subject: subject.key(),
            name: "Intruder".into(),
            platform: Platform::Linux,
        },
    );
    assert!(matches!(
        b.store.apply_record(&forged, NOW),
        Err(TrustError::NotTrusted)
    ));

    let mut records = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    if let RecordBody::Introduction { name, .. } = &mut records[0].body {
        *name = "Renamed".into();
    }
    assert!(matches!(
        b.store.apply_record(&records[0], NOW),
        Err(TrustError::BadSignature)
    ));
}

#[test]
fn replayed_and_rolled_back_records_are_refused() {
    let (mut a, mut b, c) = trio();
    let first = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    // An unchanged set is not re-signed (that would prompt for the unlock on
    // every reconnect), so the set changes between the two sends.
    let d = Node::personal();
    a.store
        .add_paired(
            &d.peer("Tablet"),
            Platform::Android,
            DeviceKind::Personal,
            NOW,
        )
        .unwrap();
    let second = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    let c_second = second
        .iter()
        .find(|record| record.subject() == c.key())
        .expect("C is still introduced");
    assert!(c_second.counter > first[0].counter);

    b.store.apply_record(c_second, NOW).unwrap();
    assert!(matches!(
        b.store.apply_record(c_second, NOW),
        Err(TrustError::Replay)
    ));
    // An older record about the same device is a rollback.
    assert!(matches!(
        b.store.apply_record(&first[0], NOW),
        Err(TrustError::Replay)
    ));
    assert!(b.store.device(&c.key()).is_some());
}

#[test]
fn revocation_spreads_and_beats_a_late_introduction() {
    let (mut a, mut b, c) = trio();
    // B learns of C from A, and A is told to drop C by B... first A keeps an
    // old introduction of C from before the revocation.
    let old_intro = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();

    // C is lost: the person revokes it on A.
    let revocation = a.store.revoke(&c.key(), &a.identity, NOW).unwrap();
    assert!(a.store.is_revoked(&c.key()));
    assert!(a.store.device(&c.key()).is_none());

    // B hears about the revocation first, then the late introduction arrives.
    assert_eq!(
        b.store.apply_record(&revocation, NOW).unwrap(),
        Some(DeviceEvent::Revoked {
            device: c.identity.device_id()
        })
    );
    // Refused either as older than the revocation or because the key is revoked.
    assert!(matches!(
        b.store.apply_record(&old_intro[0], NOW),
        Err(TrustError::Revoked | TrustError::Replay)
    ));
    assert!(b.store.device(&c.key()).is_none());

    // A passes the revocation on to anyone who connects later.
    let later = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    assert!(
        later
            .iter()
            .any(|r| matches!(r.body, RecordBody::Revocation { .. }))
    );
}

#[test]
fn a_revocation_before_the_device_is_known_still_blocks_it() {
    let (mut a, mut b, c) = trio();
    let intro = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    let revocation = a.store.revoke(&c.key(), &a.identity, NOW).unwrap();
    b.store.apply_record(&revocation, NOW).unwrap();
    // Refused either as older than the revocation or because the key is revoked.
    assert!(matches!(
        b.store.apply_record(&intro[0], NOW),
        Err(TrustError::Revoked | TrustError::Replay)
    ));
}

#[test]
fn a_revoked_device_can_no_longer_issue_records() {
    let (mut a, mut b, _c) = trio();
    let intro_from_a = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    let revocation_of_a = {
        // B revokes A.
        b.store.revoke(&a.key(), &b.identity, NOW).unwrap()
    };
    assert_eq!(revocation_of_a.subject(), a.key());
    assert!(matches!(
        b.store.apply_record(&intro_from_a[0], NOW),
        Err(TrustError::NotTrusted)
    ));
}

#[test]
fn undo_revokes_an_introduced_device_everywhere() {
    let (mut a, mut b, c) = trio();
    pair(&mut a, "Mac mini", &mut Node::personal(), "x"); // unrelated extra pairing
    let records = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    for r in &records {
        let _ = b.store.apply_record(r, NOW);
    }
    assert!(b.store.device(&c.key()).is_some());

    let undo = b
        .store
        .undo_introduction(&c.key(), &b.identity, NOW)
        .unwrap();
    assert!(b.store.device(&c.key()).is_none());
    // A, which trusts B, applies the undo.
    assert_eq!(
        a.store.apply_record(&undo, NOW).unwrap(),
        Some(DeviceEvent::Revoked {
            device: c.identity.device_id()
        })
    );
    // A directly paired device cannot be "undone".
    assert!(matches!(
        a.store.undo_introduction(&b.key(), &a.identity, NOW),
        Err(TrustError::NotIntroduced)
    ));
}

#[test]
fn a_record_about_this_device_is_refused() {
    let (mut a, mut b, _c) = trio();
    let revocation_of_b = a.store.revoke(&b.key(), &a.identity, NOW).unwrap();
    assert!(matches!(
        b.store.apply_record(&revocation_of_b, NOW),
        Err(TrustError::SelfReference)
    ));
}

#[test]
fn direct_repairing_brings_back_a_revoked_device_on_that_device_only() {
    let (mut a, mut b, c) = trio();
    let revocation = b.store.revoke(&c.key(), &b.identity, NOW).unwrap();
    a.store.apply_record(&revocation, NOW).unwrap();
    assert!(a.store.is_revoked(&c.key()));

    // The person pairs C with A again, in person.
    a.store
        .add_paired(&c.peer("Tablet"), Platform::Ios, DeviceKind::Personal, NOW)
        .unwrap();
    assert!(!a.store.is_revoked(&c.key()));
    assert!(a.store.device(&c.key()).is_some());

    // The old revocation, delivered again, does not remove it a second time.
    assert!(matches!(
        a.store.apply_record(&revocation, NOW),
        Err(TrustError::Replay)
    ));
    assert!(a.store.device(&c.key()).is_some());
}

#[test]
fn record_wire_format_round_trips_and_is_strict() {
    let (mut a, b, _c) = trio();
    let records = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    let record = &records[0];
    let bytes = record.encode();
    assert_eq!(&SignedRecord::decode(&bytes).unwrap(), record);
    assert!(SignedRecord::decode(&bytes[..bytes.len() - 1]).is_err());
    let mut extra = bytes.clone();
    extra.push(0);
    assert!(SignedRecord::decode(&extra).is_err());
    let mut bad_kind = bytes;
    bad_kind[0] = 9;
    assert!(SignedRecord::decode(&bad_kind).is_err());
}

// ---- saved & my devices ----

#[test]
fn saved_device_defaults_and_queries() {
    let mut laptop = Node::personal();
    let friend = Node::personal();
    let own = Node::personal();

    laptop
        .store
        .add_paired(
            &friend.peer("Friend PC"),
            Platform::Windows,
            DeviceKind::Saved,
            NOW,
        )
        .unwrap();
    laptop
        .store
        .add_paired(&own.peer("iPad"), Platform::Ios, DeviceKind::Personal, NOW)
        .unwrap();

    let saved = laptop.store.device(&friend.key()).unwrap();
    assert!(saved.is_saved());
    assert!(!saved.is_mine());
    assert_eq!(saved.permissions, Permissions::SAVED_DEFAULT);
    assert!(saved.ask_each_time);
    assert_eq!(saved.last_seen, 0);
    assert_eq!(saved.nickname, None);
    assert_eq!(saved.display_name(), "Friend PC");
    assert_eq!(
        saved.feature_switches,
        FeatureSwitches::default_for(DeviceKind::Saved)
    );
    assert!(laptop.store.allows(&friend.key(), Permissions::VIEW));
    assert!(laptop.store.allows(&friend.key(), Permissions::CONTROL));
    assert!(!laptop.store.allows(&friend.key(), Permissions::CLIPBOARD));
    assert!(!laptop.store.allows(&friend.key(), Permissions::FILES));

    let mine = laptop.store.device(&own.key()).unwrap();
    assert!(mine.is_mine());
    assert!(!mine.is_saved());
    assert_eq!(mine.permissions, Permissions::ALL_PERSONAL);
    assert!(!mine.ask_each_time);
    assert_eq!(
        mine.feature_switches,
        FeatureSwitches::default_for(DeviceKind::Personal)
    );

    assert_eq!(laptop.store.my_devices().len(), 1);
    assert_eq!(laptop.store.my_devices()[0].public_key, own.key());
    assert_eq!(laptop.store.saved_devices().len(), 1);
    assert_eq!(laptop.store.saved_devices()[0].public_key, friend.key());

    // Saved toggles and ask_each_time persist across reload.
    laptop
        .store
        .set_ask_each_time(&friend.key(), false)
        .unwrap();
    laptop
        .store
        .set_permissions(
            &friend.key(),
            Permissions::SAVED_DEFAULT.union(Permissions::CLIPBOARD),
        )
        .unwrap();
    let mut switches = FeatureSwitches::default_for(DeviceKind::Saved);
    switches.set(FeatureSwitches::SESSION_CLIPBOARD, true);
    laptop
        .store
        .set_feature_switches(&friend.key(), switches)
        .unwrap();
    laptop
        .store
        .set_nickname(&friend.key(), Some("Work PC".into()))
        .unwrap();

    let reloaded = laptop.reload();
    let reloaded_saved = reloaded.device(&friend.key()).unwrap();
    assert!(!reloaded_saved.ask_each_time);
    assert!(reloaded_saved.permissions.contains(Permissions::CLIPBOARD));
    assert_eq!(reloaded_saved.feature_switches, switches);
    assert_eq!(reloaded_saved.display_name(), "Work PC");
}

#[test]
fn saved_devices_are_never_introduced_and_cannot_sign_records_or_approvals() {
    let (mut a, mut b, _c) = trio();
    let friend = Node::personal();
    a.store
        .add_paired(
            &friend.peer("Friend Laptop"),
            Platform::Windows,
            DeviceKind::Saved,
            NOW,
        )
        .unwrap();

    // Friend is not in A's introductions to B.
    let records = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    assert!(records.iter().all(|r| r.subject() != friend.key()));
    // And A never prepares or sends introductions to Friend.
    assert!(matches!(
        a.store.has_pending_introductions(&friend.key()),
        Err(TrustError::NotTrusted)
    ));
    assert!(matches!(
        a.store.records_for(&friend.key(), &a.identity, NOW),
        Err(TrustError::NotTrusted)
    ));
    assert!(matches!(
        a.store
            .records_for_without_prompt(&friend.key(), &a.identity, NOW),
        Err(TrustError::NotTrusted)
    ));

    // Friend cannot sign a record.
    let target = Node::personal();
    let forged = SignedRecord::sign(
        &friend.identity,
        1,
        NOW,
        RecordBody::Introduction {
            subject: target.key(),
            name: "Target".into(),
            platform: Platform::Linux,
        },
    );
    assert!(matches!(
        a.store.apply_record(&forged, NOW),
        Err(TrustError::NotTrusted)
    ));

    // Friend cannot sign an approval.
    let request = a
        .store
        .request_approval(target.key(), "Target", Platform::Linux, NOW)
        .unwrap();
    // Even if Friend has A as a Saved device, Friend cannot approve for A.
    let mut friend_mut = friend;
    friend_mut
        .store
        .add_paired(&a.peer("A"), Platform::Windows, DeviceKind::Saved, NOW)
        .unwrap();
    assert!(matches!(
        friend_mut
            .store
            .approve(&request, Permissions::VIEW, &friend_mut.identity, NOW),
        Err(TrustError::NotTrusted)
    ));
    let forged_approval = Approval::sign(&friend_mut.identity, &request, Permissions::ALL_PERSONAL);
    assert!(matches!(
        a.store.apply_approval(&forged_approval, NOW),
        Err(TrustError::NotTrusted)
    ));
    let _ = &mut b;
}

#[test]
fn introduction_upgrades_a_saved_device_and_revocation_removes_it() {
    let (mut a, mut b, _c) = trio();
    let d = Node::personal();

    // B first knew D as a Saved device.
    b.store
        .add_paired(&d.peer("D old"), Platform::Windows, DeviceKind::Saved, NOW)
        .unwrap();
    assert!(b.store.device(&d.key()).unwrap().is_saved());

    // A pairs D as Personal ("My Devices") and introduces D to B.
    a.store
        .add_paired(&d.peer("D"), Platform::Windows, DeviceKind::Personal, NOW)
        .unwrap();
    let records = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    let d_intro = records
        .iter()
        .find(|r| r.subject() == d.key())
        .expect("A introduces D");

    let event = b.store.apply_record(d_intro, NOW + 10).unwrap();
    assert_eq!(
        event,
        Some(DeviceEvent::Introduced {
            device: d.identity.device_id(),
            introduced_by: a.identity.device_id(),
        })
    );
    let upgraded = b.store.device(&d.key()).unwrap();
    assert!(upgraded.is_mine());
    assert_eq!(upgraded.permissions, Permissions::ALL_PERSONAL);
    assert!(!upgraded.ask_each_time);
    assert_eq!(upgraded.introduced_by, Some(a.key()));
    assert_eq!(
        upgraded.feature_switches,
        FeatureSwitches::default_for(DeviceKind::Personal)
    );

    // Revoking a Saved device via a Personal peer's record removes it too.
    let e = Node::personal();
    b.store
        .add_paired(&e.peer("E"), Platform::Linux, DeviceKind::Saved, NOW)
        .unwrap();
    let revocation = a.store.revoke(&e.key(), &a.identity, NOW + 20).unwrap();
    let rev_event = b.store.apply_record(&revocation, NOW + 20).unwrap();
    assert_eq!(
        rev_event,
        Some(DeviceEvent::Revoked {
            device: e.identity.device_id(),
        })
    );
    assert!(b.store.device(&e.key()).is_none());
    assert!(b.store.is_revoked(&e.key()));
}

#[test]
fn promote_to_mine_and_remove_saved_device() {
    let mut a = Node::personal();
    let b = Node::personal();
    let c = Node::personal();
    a.store
        .add_paired(&b.peer("B"), Platform::Windows, DeviceKind::Personal, NOW)
        .unwrap();
    a.store
        .add_paired(&c.peer("C"), Platform::MacOs, DeviceKind::Saved, NOW)
        .unwrap();

    // Unknown key is refused.
    let stranger = Node::personal();
    assert!(matches!(
        a.store.promote_to_mine(&stranger.key(), NOW),
        Err(TrustError::UnknownDevice)
    ));
    assert!(matches!(
        a.store.promote_to_mine_without_prompt(&stranger.key()),
        Err(TrustError::UnknownDevice)
    ));

    // remove_saved_device refuses Personal and Unknown.
    assert!(matches!(
        a.store.remove_saved_device(&b.key()),
        Err(TrustError::NotTrusted)
    ));
    assert!(matches!(
        a.store.remove_saved_device(&stranger.key()),
        Err(TrustError::UnknownDevice)
    ));

    // Promote C to My Devices.
    let unlocks_before = a.keystore.unlock_count();
    let event = a.store.promote_to_mine(&c.key(), NOW + 5).unwrap();
    assert_eq!(
        event,
        DeviceEvent::Paired {
            device: c.identity.device_id()
        }
    );
    assert_eq!(a.keystore.unlock_count(), unlocks_before + 1);
    let promoted = a.store.device(&c.key()).unwrap();
    assert!(promoted.is_mine());
    assert_eq!(promoted.permissions, Permissions::ALL_PERSONAL);
    assert!(!promoted.ask_each_time);
    assert_eq!(
        promoted.feature_switches,
        FeatureSwitches::default_for(DeviceKind::Personal)
    );
    // B now has pending introductions for C!
    assert!(a.store.has_pending_introductions(&b.key()).unwrap());

    // A separate Saved device can be removed locally without affecting My Devices.
    let d = Node::personal();
    a.store
        .add_paired(&d.peer("D"), Platform::Android, DeviceKind::Saved, NOW)
        .unwrap();
    a.store.remove_saved_device(&d.key()).unwrap();
    assert!(a.store.device(&d.key()).is_none());
    assert!(!a.store.is_revoked(&d.key()));
    assert!(a.reload().device(&d.key()).is_none());
}

#[test]
fn touch_batches_writes_and_stale_my_devices_uses_review_threshold() {
    let mut a = Node::personal();
    let b = Node::personal();
    let c = Node::personal();
    a.store
        .add_paired(
            &b.peer("Old PC"),
            Platform::Windows,
            DeviceKind::Personal,
            1_000,
        )
        .unwrap();
    a.store
        .add_paired(&c.peer("Phone"), Platform::Ios, DeviceKind::Personal, 1_000)
        .unwrap();

    // Unknown device refused.
    assert!(matches!(
        a.store.touch(&Node::personal().key(), 2_000),
        Err(TrustError::UnknownDevice)
    ));

    // First touch (from last_seen == 0) updates and persists immediately.
    a.store.touch(&b.key(), 1_500).unwrap();
    assert_eq!(a.store.device(&b.key()).unwrap().last_seen, 1_500);
    assert_eq!(a.reload().device(&b.key()).unwrap().last_seen, 1_500);

    // Touch within 3600s does not persist.
    a.store.touch(&b.key(), 1_500 + 3_599).unwrap();
    assert_eq!(a.store.device(&b.key()).unwrap().last_seen, 1_500);
    assert_eq!(a.reload().device(&b.key()).unwrap().last_seen, 1_500);

    // Touch at >= 3600s persists.
    a.store.touch(&b.key(), 1_500 + 3_600).unwrap();
    assert_eq!(a.store.device(&b.key()).unwrap().last_seen, 5_100);
    assert_eq!(a.reload().device(&b.key()).unwrap().last_seen, 5_100);

    // Touch C much later so only B is stale after 90 days.
    let review_secs = crate::trust::MY_DEVICES_REVIEW_AFTER.as_secs();
    assert_eq!(crate::trust::MY_DEVICES_SOFT_CAP, 8);
    a.store.touch(&c.key(), 5_100 + review_secs - 10).unwrap();

    let stale = a.store.stale_my_devices(5_100 + review_secs, review_secs);
    assert_eq!(stale.len(), 1);
    assert_eq!(stale[0].public_key, b.key());
}

#[test]
fn v1_trust_file_is_backed_up_and_reset_while_corrupt_v2_is_unusable() {
    let a = Node::personal();
    let path = a.dir.path().join(TRUST_FILE);
    let backup_path = a.dir.path().join("trust.sealed.v1.bak");

    // Write a sealed v1 payload.
    let v1_json = serde_json::json!({
        "version": 1,
        "room_mode": false,
        "owner": enc(&a.key()),
        "own_counter": 5,
        "devices": [{
            "public_key": enc(&Node::personal().key()),
            "name": "Legacy",
            "platform": 1,
            "room": false,
            "permissions": 15,
            "added_at": 100,
            "introduced_by": null
        }],
        "revoked": [],
        "seen": [],
        "revocations": []
    });
    let v1_sealed = a
        .keystore
        .seal(&serde_json::to_vec(&v1_json).unwrap())
        .unwrap();
    fs::write(&path, &v1_sealed).unwrap();

    let migrated = a.reload();
    assert_eq!(migrated.devices(), []);
    assert!(backup_path.exists());
    assert_eq!(fs::read(&backup_path).unwrap(), v1_sealed);

    // Reloading the newly persisted v2 store succeeds cleanly.
    let reloaded_v2 = a.reload();
    assert_eq!(reloaded_v2.devices(), []);

    // A corrupt v2 file still returns Unusable and is not overwritten.
    let corrupt_v2 = a
        .keystore
        .seal(br#"{"version":2,"owner":"bad","devices":[]}"#)
        .unwrap();
    fs::write(&path, &corrupt_v2).unwrap();
    assert!(matches!(
        TrustStore::load_or_create(&a.identity, a.keystore.clone(), a.dir.path()),
        Err(TrustError::Unusable(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), corrupt_v2);
}

#[test]
fn name_update_validates_counter_signature_nickname_and_reintroduces() {
    let (mut a, mut b, mut c) = trio();
    // Introduce C to B via A first.
    let initial_records = a.store.records_for(&b.key(), &a.identity, NOW).unwrap();
    assert_eq!(initial_records.len(), 1);
    b.store.apply_record(&initial_records[0], NOW).unwrap();
    assert_eq!(b.store.device(&c.key()).unwrap().name, "Tablet");

    // B gives C a local nickname.
    b.store
        .set_nickname(&c.key(), Some("My Sketchpad".into()))
        .unwrap();
    assert_eq!(
        b.store.device(&c.key()).unwrap().display_name(),
        "My Sketchpad"
    );

    // Wrong key signature is refused.
    let forged = crate::name::NameUpdate::sign(&b.identity, "Hacked", 1).unwrap();
    assert!(matches!(
        a.store.apply_name_update(&c.key(), &forged),
        Err(TrustError::BadSignature)
    ));

    // Unknown peer is refused.
    let stranger = Node::personal();
    let stranger_update = crate::name::NameUpdate::sign(&stranger.identity, "X", 1).unwrap();
    assert!(matches!(
        a.store.apply_name_update(&stranger.key(), &stranger_update),
        Err(TrustError::UnknownDevice)
    ));

    // Valid NameUpdate from C updates A's stored name for C.
    let update2 = crate::name::NameUpdate::sign(&c.identity, "iPad Pro", 2).unwrap();
    assert!(a.store.apply_name_update(&c.key(), &update2).unwrap());
    assert_eq!(a.store.device(&c.key()).unwrap().name, "iPad Pro");
    assert_eq!(a.reload().device(&c.key()).unwrap().name, "iPad Pro");

    // Replayed / lower counter is ignored.
    let replay1 = crate::name::NameUpdate::sign(&c.identity, "Old Name", 1).unwrap();
    assert!(!a.store.apply_name_update(&c.key(), &replay1).unwrap());
    assert!(!a.store.apply_name_update(&c.key(), &update2).unwrap());
    assert_eq!(a.store.device(&c.key()).unwrap().name, "iPad Pro");

    // A now has pending introductions for B because C's name changed!
    assert!(a.store.has_pending_introductions(&b.key()).unwrap());
    let reissued = a
        .store
        .records_for(&b.key(), &a.identity, NOW + 10)
        .unwrap();
    assert_eq!(reissued.len(), 1);
    assert_eq!(b.store.apply_record(&reissued[0], NOW + 10).unwrap(), None);

    // B's underlying name for C updated to "iPad Pro", while local nickname survived!
    let c_on_b = b.store.device(&c.key()).unwrap();
    assert_eq!(c_on_b.name, "iPad Pro");
    assert_eq!(c_on_b.nickname.as_deref(), Some("My Sketchpad"));
    assert_eq!(c_on_b.display_name(), "My Sketchpad");
    let _ = &mut c;
}

// ---- headless approvals ----

/// A headless host `h` paired with owner device `p`, and a new device `x`.
fn headless() -> (Node, Node, Node) {
    let mut h = Node::personal();
    let mut p = Node::personal();
    pair(&mut h, "Mac mini", &mut p, "Phone");
    (h, p, Node::personal())
}

#[test]
fn headless_host_accepts_an_approval_signed_by_a_trusted_device() {
    let (mut h, p, x) = headless();
    let request = h
        .store
        .request_approval(x.key(), "Laptop", Platform::Windows, NOW)
        .unwrap();
    // The request reaches P, which trusts the host and answers.
    let approval = p
        .store
        .approve(
            &request,
            Permissions::VIEW.union(Permissions::CONTROL),
            &p.identity,
            NOW,
        )
        .unwrap();
    let wire = Approval::decode(&approval.encode()).unwrap();
    let event = h.store.apply_approval(&wire, NOW).unwrap();
    assert_eq!(
        event,
        DeviceEvent::Introduced {
            device: x.identity.device_id(),
            introduced_by: p.identity.device_id()
        }
    );
    let added = h.store.device(&x.key()).unwrap();
    assert_eq!(added.name, "Laptop");
    assert_eq!(
        added.permissions,
        Permissions::VIEW.union(Permissions::CONTROL)
    );
}

#[test]
fn an_approval_cannot_exceed_what_the_host_grants_the_approver() {
    let (mut h, p, x) = headless();
    h.store
        .set_permissions(&p.key(), Permissions::VIEW)
        .unwrap();
    let request = h
        .store
        .request_approval(x.key(), "Laptop", Platform::Windows, NOW)
        .unwrap();
    let approval = p
        .store
        .approve(&request, Permissions::ALL_PERSONAL, &p.identity, NOW)
        .unwrap();
    h.store.apply_approval(&approval, NOW).unwrap();
    assert_eq!(
        h.store.device(&x.key()).unwrap().permissions,
        Permissions::VIEW
    );
}

#[test]
fn approvals_from_untrusted_or_revoked_devices_are_refused() {
    let (mut h, p, x) = headless();
    let request = h
        .store
        .request_approval(x.key(), "Laptop", Platform::Windows, NOW)
        .unwrap();

    // A stranger signs an approval for the real request.
    let stranger = Node::personal();
    let forged = Approval::sign(&stranger.identity, &request, Permissions::ALL_PERSONAL);
    assert!(matches!(
        h.store.apply_approval(&forged, NOW),
        Err(TrustError::NotTrusted)
    ));
    // The refusal did not burn the real request.
    let real = p
        .store
        .approve(&request, Permissions::VIEW, &p.identity, NOW)
        .unwrap();

    // P is revoked on the host before its answer arrives.
    h.store.revoke(&p.key(), &h.identity, NOW).unwrap();
    assert!(matches!(
        h.store.apply_approval(&real, NOW),
        Err(TrustError::NotTrusted)
    ));
    assert!(h.store.device(&x.key()).is_none());
}

#[test]
fn revoked_requester_cannot_be_approved_in_flight_or_self_approved() {
    let (mut h, p, x) = headless();

    // Self-reference in request_approval must be refused.
    assert!(matches!(
        h.store
            .request_approval(h.key(), "Self", Platform::Windows, NOW),
        Err(TrustError::SelfReference)
    ));

    let request = h
        .store
        .request_approval(x.key(), "Laptop", Platform::Windows, NOW)
        .unwrap();
    let approval = p
        .store
        .approve(&request, Permissions::VIEW, &p.identity, NOW)
        .unwrap();

    // X is revoked before the approval arrives.
    h.store.revoke(&x.key(), &h.identity, NOW).unwrap();
    assert!(matches!(
        h.store.apply_approval(&approval, NOW),
        Err(TrustError::Revoked)
    ));
    assert!(h.store.device(&x.key()).is_none());
}

#[test]
fn remote_revocation_clears_active_once_grant() {
    let (mut h, mut p, x) = headless();
    let guest = PairedPeer {
        device_id: x.identity.device_id(),
        public_key: x.key(),
        name: "Guest".into(),
        platform: Platform::Android,
    };
    h.store
        .add_once(
            &guest,
            Platform::Android,
            NOW,
            std::time::Duration::from_hours(1),
        )
        .unwrap();
    assert!(h.store.is_trusted_peer(&x.key()));

    // P revokes X remotely; H must clear X's `once` grant too.
    let revocation = p.store.revoke(&x.key(), &p.identity, NOW + 1).unwrap();
    h.store.apply_record(&revocation, NOW + 2).unwrap();
    assert!(
        !h.store.is_trusted_peer(&x.key()),
        "remote revocation must invalidate an active once grant"
    );
}

#[test]
fn approvals_are_single_use_expire_and_must_match_the_request() {
    let (mut h, p, x) = headless();
    let request = h
        .store
        .request_approval(x.key(), "Laptop", Platform::Windows, NOW)
        .unwrap();
    let approval = p
        .store
        .approve(&request, Permissions::VIEW, &p.identity, NOW)
        .unwrap();

    // Altered after signing.
    let mut tampered = approval.clone();
    tampered.permissions = Permissions::ALL_PERSONAL;
    assert!(matches!(
        h.store.apply_approval(&tampered, NOW),
        Err(TrustError::BadSignature)
    ));

    h.store.apply_approval(&approval, NOW).unwrap();
    assert!(matches!(
        h.store.apply_approval(&approval, NOW),
        Err(TrustError::UnknownApproval)
    ));

    // Too late.
    let late_request = h
        .store
        .request_approval(Node::personal().key(), "Late", Platform::Linux, NOW)
        .unwrap();
    let late = p
        .store
        .approve(&late_request, Permissions::VIEW, &p.identity, NOW)
        .unwrap();
    assert!(matches!(
        h.store
            .apply_approval(&late, NOW + APPROVAL_LIFETIME.as_secs()),
        Err(TrustError::ApprovalExpired)
    ));
    assert!(matches!(
        p.store.approve(
            &late_request,
            Permissions::VIEW,
            &p.identity,
            NOW + APPROVAL_LIFETIME.as_secs()
        ),
        Err(TrustError::ApprovalExpired)
    ));
}

#[test]
fn approving_needs_the_unlock_and_a_host_the_approver_trusts() {
    let (mut h, p, x) = headless();
    let request = h
        .store
        .request_approval(x.key(), "Laptop", Platform::Windows, NOW)
        .unwrap();
    p.keystore.set_unlock_denied(true);
    assert!(matches!(
        p.store
            .approve(&request, Permissions::VIEW, &p.identity, NOW),
        Err(TrustError::KeyStore(KeyStoreError::Denied))
    ));
    // A device that does not know the host refuses to answer for it.
    let outsider = Node::personal();
    assert!(matches!(
        outsider
            .store
            .approve(&request, Permissions::VIEW, &outsider.identity, NOW),
        Err(TrustError::NotTrusted)
    ));
}

#[test]
fn an_approval_names_who_asks_and_for_which_device() {
    let (mut h, p, x) = headless();
    let request = h
        .store
        .request_approval(x.key(), "Laptop", Platform::Windows, NOW)
        .unwrap();
    let summary = p.store.describe_approval(&request, NOW).unwrap();
    assert_eq!(summary.requester_name, "Laptop");
    assert_eq!(summary.requester_platform, Platform::Windows);
    assert_eq!(summary.host_name, "Mac mini");
    // The unlock prompt itself names both, so even a phone app that shows no
    // dialog of its own never asks the person to approve a nameless stranger.
    p.store
        .approve(&request, Permissions::VIEW, &p.identity, NOW)
        .unwrap();
    assert_eq!(
        p.keystore.last_unlock_reason().as_deref(),
        Some("Let Laptop use Mac mini")
    );
    // A device that does not know the host learns nothing from the request.
    let outsider = Node::personal();
    assert!(matches!(
        outsider.store.describe_approval(&request, NOW),
        Err(TrustError::NotTrusted)
    ));
    assert!(matches!(
        p.store.describe_approval(&request, request.expires_at),
        Err(TrustError::ApprovalExpired)
    ));
}

#[test]
fn an_approval_shows_a_hostile_name_as_one_short_line() {
    let (mut h, p, x) = headless();
    let mut request = h
        .store
        .request_approval(x.key(), "Laptop", Platform::Windows, NOW)
        .unwrap();
    request.requester_name = format!("Mom's\nPhone\u{7}{}", "x".repeat(200));
    let summary = p.store.describe_approval(&request, NOW).unwrap();
    assert!(!summary.requester_name.chars().any(char::is_control));
    assert!(summary.requester_name.starts_with("Mom's Phone"));
    assert_eq!(summary.requester_name.chars().count(), 48);
    request.requester_name = " \t ".to_owned();
    let summary = p.store.describe_approval(&request, NOW).unwrap();
    assert_eq!(summary.requester_name, "An unnamed device");
}

#[test]
fn a_revoked_device_cannot_ask_to_come_back_through_approval() {
    let (mut h, p, x) = headless();
    h.store.revoke(&x.key(), &h.identity, NOW).unwrap();
    assert!(matches!(
        h.store
            .request_approval(x.key(), "Laptop", Platform::Windows, NOW),
        Err(TrustError::Revoked)
    ));
    let _ = p;
}

#[test]
fn approval_requests_round_trip_and_are_strict() {
    let (mut h, _p, x) = headless();
    let request = h
        .store
        .request_approval(x.key(), "Laptop", Platform::Windows, NOW)
        .unwrap();
    let bytes = request.encode();
    assert_eq!(ApprovalRequest::decode(&bytes).unwrap(), request);
    assert!(ApprovalRequest::decode(&bytes[..bytes.len() - 1]).is_err());
    let mut extra = bytes;
    extra.push(0);
    assert!(ApprovalRequest::decode(&extra).is_err());
}

/// Plan 17 WK2: wake details live inside the sealed trust file, next to the
/// device they wake, and go when the device goes.
#[test]
fn wake_details_round_trip_with_the_device_and_leave_with_it() {
    let mut a = Node::personal();
    let mut b = Node::personal();
    pair(&mut a, "A", &mut b, "B");
    let host = b.key();

    // Without wake details the sealed document has no new key at all, so it is
    // byte-identical to the version-1 format (`FORMAT_VERSION` stays 1).
    let sealed = std::fs::read(a.dir.path().join("trust.sealed")).unwrap();
    let json = a.keystore.unseal(&sealed).unwrap();
    assert!(
        !String::from_utf8_lossy(&json).contains("\"wake\""),
        "a store that never saw wake details keeps the old schema"
    );

    let details = WakeDetails {
        interfaces: vec![
            crate::WakeInterface {
                mac: "3c:22:fb:12:34:56".to_owned(),
                broadcast: "192.168.1.255".to_owned(),
            },
            crate::WakeInterface {
                mac: "00-1b-63-00-00-01".to_owned(),
                broadcast: "10.0.255.255".to_owned(),
            },
        ],
    };
    assert!(a.store.set_wake(&host, details.clone()).unwrap());
    assert_eq!(a.store.wake_for(&host), Some(&details));
    assert_eq!(a.reload().wake_for(&host), Some(&details));

    let sealed = std::fs::read(a.dir.path().join("trust.sealed")).unwrap();
    let json = a.keystore.unseal(&sealed).unwrap();
    let text = String::from_utf8(json).unwrap();
    assert!(text.contains("\"wake\":{\"interfaces\":"), "{text}");

    // Parsing helpers used by the viewer's magic packet.
    let first = &details.interfaces[0];
    assert_eq!(
        first.mac_bytes(),
        Some([0x3c, 0x22, 0xfb, 0x12, 0x34, 0x56])
    );
    assert_eq!(
        details.interfaces[1].mac_bytes(),
        Some([0x00, 0x1b, 0x63, 0x00, 0x00, 0x01]),
        "hyphen-separated MACs parse too"
    );
    assert_eq!(
        first.broadcast_v4(),
        Some(std::net::Ipv4Addr::new(192, 168, 1, 255))
    );
    assert!(
        crate::WakeInterface {
            mac: "3c:22:fb:12:34".to_owned(),
            broadcast: "192.168.1.255".to_owned(),
        }
        .mac_bytes()
        .is_none()
    );
    assert!(
        crate::WakeInterface {
            mac: "3c:22:fb:12:34:56:78".to_owned(),
            broadcast: "192.168.1.255".to_owned(),
        }
        .mac_bytes()
        .is_none()
    );
    assert!(
        crate::WakeInterface {
            mac: "zz:22:fb:12:34:56".to_owned(),
            broadcast: "192.168.1.255".to_owned(),
        }
        .mac_bytes()
        .is_none()
    );

    // Only a known device takes details: an unknown key stores nothing.
    let stranger = Node::personal();
    assert!(!a.store.set_wake(&stranger.key(), details.clone()).unwrap());

    // "Forget everything" deletes the whole identity directory, trust file
    // included; revoking one device has to do the same for its wake details.
    a.store.revoke(&host, &a.identity, NOW).unwrap();
    assert_eq!(a.store.wake_for(&host), None);
    assert_eq!(a.reload().wake_for(&host), None);
}

/// Plan 14 PR2: the advertising key a trusted host sends over the session
/// belongs to that device record, survives a reload, and is what turns a scan's
/// rid into a real name.
#[test]
fn advertising_keys_round_trip_and_resolve_rids() {
    let mut a = Node::personal();
    let mut b = Node::personal();
    pair(&mut a, "A", &mut b, "B");
    let host = b.key();
    let now = std::time::UNIX_EPOCH + std::time::Duration::from_hours(20_000 * 24 + 1);

    // A store that never received a key has no new field at all.
    let sealed = std::fs::read(a.dir.path().join("trust.sealed")).unwrap();
    let json = a.keystore.unseal(&sealed).unwrap();
    assert!(
        !String::from_utf8_lossy(&json).contains("\"adv_key\""),
        "a store that never saw a key keeps the old schema"
    );

    let key = [0x5au8; crate::ADVERTISING_KEY_LEN];
    assert!(a.store.set_advertising_key(&host, key).unwrap());
    assert_eq!(a.store.advertising_key_for(&host), Some(key));
    assert_eq!(a.reload().advertising_key_for(&host), Some(key));

    let sealed = std::fs::read(a.dir.path().join("trust.sealed")).unwrap();
    let json = a.keystore.unseal(&sealed).unwrap();
    assert!(String::from_utf8_lossy(&json).contains("\"adv_key\""));

    // Today's and yesterday's rids both resolve to the device that sent it.
    let advertising = crate::AdvertisingKey::from_bytes(key);
    let today = advertising.today(now);
    let yesterday = advertising.expected_rids(now)[1];
    assert_eq!(
        a.store
            .device_for_rid(&today.bytes, now)
            .map(|d| d.public_key),
        Some(host)
    );
    assert_eq!(
        a.store
            .device_for_rid(&yesterday.bytes, now)
            .map(|d| d.public_key),
        Some(host)
    );
    assert!(a.store.device_for_rid(&[0u8; 8], now).is_none());

    // Only a known device's key is stored: a stranger leaves nothing behind.
    let stranger = Node::personal();
    assert!(!a.store.set_advertising_key(&stranger.key(), key).unwrap());

    // Revoking the device removes its key with it.
    a.store.revoke(&host, &a.identity, NOW).unwrap();
    assert_eq!(a.store.advertising_key_for(&host), None);
    assert!(a.store.device_for_rid(&today.bytes, now).is_none());
}

#[test]
fn a_legacy_control_grant_gains_files_once() {
    let mut a = Node::personal();
    let mut b = Node::personal();
    pair(&mut a, "a", &mut b, "b");
    let b_key = b.key();
    a.store
        .set_permissions(
            &b_key,
            Permissions::VIEW
                .union(Permissions::CONTROL)
                .union(Permissions::CLIPBOARD),
        )
        .unwrap();

    // Simulate a store written before the grant existed: the field is absent,
    // so serde reads the version as zero.
    let path = a.dir.path().join("trust.sealed");
    let sealed = std::fs::read(&path).unwrap();
    let json = a.keystore.unseal(&sealed).unwrap();
    let legacy = String::from_utf8(json)
        .unwrap()
        .replace("\"files_version\":1", "\"files_version\":0");
    let sealed = a.keystore.seal(legacy.as_bytes()).unwrap();
    std::fs::write(&path, sealed).unwrap();

    let mut upgraded = a.reload();
    assert!(
        upgraded.allows(&b_key, Permissions::FILES),
        "a personal device that can control this screen keeps its file drop"
    );

    // The upgrade is recorded on disk, so an explicit downgrade after it is
    // not silently undone by the next launch.
    upgraded
        .set_permissions(&b_key, Permissions::VIEW.union(Permissions::CONTROL))
        .unwrap();
    assert!(!a.reload().allows(&b_key, Permissions::FILES));
}

// ---- one-time devices ----

use std::time::{Duration, Instant};

use crate::trust::{ONCE_LIFETIME, ONCE_RECONNECT_GRACE, ONCE_START_WINDOW};

#[test]
fn a_once_device_is_trusted_without_an_unlock_and_never_stored() {
    let mut host = Node::personal();
    let visitor = Node::personal();
    host.keystore.set_unlock_denied(true);
    let unlocks = host.keystore.unlock_count();
    host.store
        .add_once(
            &visitor.peer("Student laptop"),
            Platform::Windows,
            NOW,
            ONCE_START_WINDOW,
        )
        .unwrap();
    assert_eq!(host.keystore.unlock_count(), unlocks, "no unlock for once");
    let key = visitor.key();
    assert!(host.store.is_trusted_peer(&key));
    assert!(host.store.is_once(&key));
    assert!(host.store.allows(&key, Permissions::CONTROL));
    assert!(!host.store.allows(&key, Permissions::CLIPBOARD));
    assert!(!host.store.allows(&key, Permissions::FILES));
    assert!(host.store.devices().is_empty(), "not listed as trusted");
    assert_eq!(host.store.once_devices().len(), 1);
    // Nothing reached the file.
    let reloaded = host.reload();
    assert!(reloaded.device(&key).is_none());
    assert!(!reloaded.is_trusted_peer(&key));
}

#[test]
fn a_once_device_gets_no_introductions_and_cannot_sign_records() {
    let (mut a, b, _c) = trio();
    let visitor = Node::personal();
    a.store
        .add_once(
            &visitor.peer("Visitor"),
            Platform::Android,
            NOW,
            ONCE_START_WINDOW,
        )
        .unwrap();
    assert!(a.store.has_pending_introductions(&visitor.key()).is_err());
    let forged = SignedRecord::sign(
        &visitor.identity,
        1,
        NOW,
        RecordBody::Revocation { subject: b.key() },
    );
    assert!(a.store.apply_record(&forged, NOW).is_err());
    assert!(a.store.device(&b.key()).is_some());
}

#[test]
fn once_trust_runs_out_unless_a_session_holds_it() {
    let mut host = Node::personal();
    let visitor = Node::personal();
    let key = visitor.key();
    let start = Instant::now();
    host.store
        .add_once_at(
            &visitor.peer("Visitor"),
            Platform::Unknown,
            NOW,
            ONCE_START_WINDOW,
            start,
        )
        .unwrap();
    let once = &mut host.store.once;
    let second = Duration::from_secs(1);
    assert!(
        once.get(
            &key,
            (start + ONCE_START_WINDOW).checked_sub(second).unwrap()
        )
        .is_some()
    );
    assert!(
        once.get(&key, start + ONCE_START_WINDOW).is_none(),
        "an unused start window ends"
    );

    // A session that starts in time holds the trust past the window.
    let begun = start + Duration::from_secs(10);
    let left = once.begin(&key, begun).unwrap();
    assert_eq!(
        left,
        ONCE_LIFETIME.checked_sub(Duration::from_secs(10)).unwrap()
    );
    let later = start + Duration::from_mins(30);
    assert!(once.get(&key, later).is_some());
    // It ends: a short grace for a reconnect, then nothing.
    once.end(&key, later);
    assert!(
        once.get(
            &key,
            (later + ONCE_RECONNECT_GRACE).checked_sub(second).unwrap()
        )
        .is_some()
    );
    assert!(once.get(&key, later + ONCE_RECONNECT_GRACE).is_none());
    assert!(once.begin(&key, later + ONCE_RECONNECT_GRACE).is_none());
}

#[test]
fn once_trust_never_outlives_its_lifetime_even_mid_session() {
    let mut host = Node::personal();
    let visitor = Node::personal();
    let key = visitor.key();
    let start = Instant::now();
    host.store
        .add_once_at(
            &visitor.peer("Visitor"),
            Platform::Unknown,
            NOW,
            ONCE_START_WINDOW,
            start,
        )
        .unwrap();
    let once = &mut host.store.once;
    once.begin(&key, start).unwrap();
    assert!(once.get(&key, start + ONCE_LIFETIME).is_none());
}

#[test]
fn a_stored_device_keeps_its_trust_when_paired_once() {
    let mut a = Node::personal();
    let mut b = Node::personal();
    pair(&mut a, "Mac", &mut b, "PC");
    a.store
        .add_once(&b.peer("PC"), Platform::Windows, NOW, ONCE_START_WINDOW)
        .unwrap();
    assert!(!a.store.is_once(&b.key()));
    assert!(a.store.begin_once(&b.key()).is_none());
    assert!(a.store.allows(&b.key(), Permissions::FILES));
}

#[test]
fn forgetting_ends_once_trust() {
    let mut host = Node::personal();
    let visitor = Node::personal();
    host.store
        .add_once(
            &visitor.peer("Visitor"),
            Platform::Unknown,
            NOW,
            ONCE_START_WINDOW,
        )
        .unwrap();
    assert!(host.store.forget_once(&visitor.key()));
    assert!(!host.store.is_trusted_peer(&visitor.key()));
    assert!(!host.store.forget_once(&visitor.key()));
}

/// The Mac app removes a device through its own handle while the host runs.
#[test]
fn a_device_removed_through_another_handle_is_no_longer_trusted() {
    use std::sync::Mutex;

    let (a, b, c) = trio();
    let mut settings = a.reload();
    let guest = [7; PUBLIC_KEY_LEN];
    let host = Mutex::new(a.store);
    let one_time = PairedPeer {
        public_key: guest,
        ..b.peer("Guest")
    };
    host.lock()
        .unwrap()
        .add_once(
            &one_time,
            Platform::Ios,
            NOW,
            std::time::Duration::from_mins(1),
        )
        .unwrap();
    assert!(lock_trust(&host).unwrap().is_trusted_peer(&b.key()));

    settings.revoke(&b.key(), &a.identity, NOW).unwrap();
    // The host saves its own news next, which must not bring the device back.
    let later = NOW + 10_000;
    lock_trust(&host).unwrap().touch(&c.key(), later).unwrap();
    let store = lock_trust(&host).unwrap();
    assert!(!store.is_trusted_peer(&b.key()) && store.is_revoked(&b.key()));
    assert!(store.is_trusted_peer(&c.key()));
    assert!(store.is_trusted_peer(&guest), "a one-time visit goes on");
    drop(store);
    let saved = TrustStore::load_or_create(&a.identity, a.keystore.clone(), a.dir.path()).unwrap();
    assert!(saved.is_revoked(&b.key()));
    assert_eq!(saved.device(&c.key()).unwrap().last_seen, later);

    // A file that can't be read trusts no one, and is not overwritten.
    let path = a.dir.path().join(TRUST_FILE);
    std::fs::write(&path, b"damaged").unwrap();
    assert!(lock_trust(&host).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"damaged");

    // "Forget everything" deletes the file.
    std::fs::remove_file(&path).unwrap();
    let store = lock_trust(&host).unwrap();
    assert!(store.devices().is_empty() && !store.is_trusted_peer(&guest));
}
