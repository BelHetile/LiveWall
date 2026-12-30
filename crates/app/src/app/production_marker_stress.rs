//! Independent production/staging authority oracle. Synthetic values only:
//! no application, profile, Security.framework, file or updater invocation.
use uuid::Uuid;

use crate::control::{
    InstallMarker, ProductionBinding, ProductionInstallPhase, StagingBinding, UpdateDocuments, UpdateIdentity,
};

use super::{
    ReadinessFacts, RecoveryReviewState, RecoveryReviewTicket, UpdateControl, UpdateReadiness, UpdateReservation,
};

const DEFAULT_SEED: u32 = 0xb7e1_68a5;

fn seed() -> u32 {
    let value = match std::env::var("LIVEWALL_QA_SEED") {
        Ok(value) => value.parse::<u32>().expect("LIVEWALL_QA_SEED must be a decimal u32"),
        Err(std::env::VarError::NotPresent) => DEFAULT_SEED,
        Err(error) => panic!("invalid LIVEWALL_QA_SEED: {error}"),
    };
    assert_ne!(value, 0, "LIVEWALL_QA_SEED must be nonzero");
    println!("production marker property seed={value}; reproduce with LIVEWALL_QA_SEED={value}");
    value
}

fn advance(state: &mut u32) -> u8 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    u8::try_from(1 + *state % 127).unwrap()
}

#[derive(Clone, Copy)]
struct Observation {
    owner: Uuid,
    binding: ProductionBinding,
    build: u64,
    cdhash: [u8; 20],
    executable: [u8; 32],
    documents: UpdateDocuments,
}

impl Observation {
    fn matches(&self, marker: &InstallMarker) -> bool {
        marker.matches_production_review_candidate(
            self.owner,
            self.binding,
            self.build,
            self.cdhash,
            self.executable,
            self.documents,
        )
    }

    fn different(&self, field: usize, identity: &UpdateIdentity) -> Self {
        let mut changed = *self;
        match field {
            0 => changed.owner = Uuid::nil(),
            1 => changed.binding.control_dev ^= 1,
            2 => changed.binding.control_ino ^= 1,
            3 => changed.binding.parent_dev ^= 1,
            4 => changed.binding.parent_ino ^= 1,
            5 => changed.binding.app_path_sha256[0] ^= 1,
            6 => changed.binding.bundle_id_sha256[0] ^= 1,
            7 => changed.binding.key_sha256[0] ^= 1,
            8 => changed.binding.feed_sha256[0] ^= 1,
            9 => changed.build = identity.from_build,
            10 => changed.cdhash = identity.from_cdhash,
            11 => changed.executable = identity.from_executable,
            12 => changed.documents.library[0] ^= 1,
            13 => changed.documents.settings = changed.documents.settings.map_or(Some([1; 32]), |_| None),
            14 => changed.documents.settings = Some([0; 32]),
            _ => changed.build = 0,
        }
        changed
    }
}

fn fixture(iteration: u64, state: &mut u32) -> (Observation, Uuid, UpdateIdentity, StagingBinding) {
    let a = advance(state);
    let b = a + 128;
    let owner = Uuid::from_u128(u128::from(*state) + 1);
    let generation = Uuid::from_u128((u128::from(*state) << 64) | u128::from(iteration + 1));
    let from = if iteration.is_multiple_of(9) { u64::MAX - 1 } else { iteration + 1 };
    let identity = UpdateIdentity {
        from_build: from,
        target_build: from + 1,
        from_cdhash: [a; 20],
        target_cdhash: [b; 20],
        from_executable: [a; 32],
        target_executable: [b; 32],
    };
    let binding = ProductionBinding {
        control_dev: 11,
        control_ino: iteration * 4 + 1,
        parent_dev: 11,
        parent_ino: iteration * 4 + 2,
        app_path_sha256: [a; 32],
        bundle_id_sha256: [b; 32],
        key_sha256: [a; 32],
        feed_sha256: [b; 32],
    };
    let documents = UpdateDocuments { library: [a; 32], settings: iteration.is_multiple_of(2).then_some([b; 32]) };
    let staging_binding = StagingBinding {
        nonce: *generation.as_bytes(),
        root_dev: 11,
        root_ino: iteration * 4 + 1,
        data_dev: 11,
        data_ino: iteration * 4 + 2,
        sources_dev: 11,
        sources_ino: iteration * 4 + 3,
        key_sha256: binding.key_sha256,
        feed_sha256: binding.feed_sha256,
    };
    (
        Observation {
            owner,
            binding,
            build: identity.target_build,
            cdhash: identity.target_cdhash,
            executable: identity.target_executable,
            documents,
        },
        generation,
        identity,
        staging_binding,
    )
}

fn matches_stage(observed: &Observation, marker: &InstallMarker, staging_binding: StagingBinding) -> bool {
    marker.matches_target(
        observed.owner,
        staging_binding,
        observed.build,
        observed.cdhash,
        observed.executable,
        observed.documents,
    )
}

#[test]
fn seeded_production_proof_rejects_all_single_field_changes_and_cross_mode_replay() {
    let mut state = seed();
    let mut prior = UpdateReservation(Uuid::nil());
    for tick in 0..512 {
        let (observation, generation, identity, staging_binding) = fixture(tick, &mut state);
        let reserved = InstallMarker::with_production(
            observation.owner,
            generation,
            identity,
            observation.binding,
            observation.documents,
        );
        assert!(reserved.valid_for(observation.owner));
        assert!(!observation.matches(&reserved));
        let attempt = reserved.advanced_production(ProductionInstallPhase::LateAttempted).unwrap();
        assert!(!observation.matches(&attempt));
        let final_marker = attempt.advanced_production(ProductionInstallPhase::LateEligibilityObserved).unwrap();
        assert!(!final_marker.final_authorized);
        assert!(final_marker.authorized().is_none());
        assert!(observation.matches(&final_marker));
        assert!(!matches_stage(&observation, &final_marker, staging_binding));
        for field in 0..16 {
            assert!(!observation.different(field, &identity).matches(&final_marker), "changed field {field}");
        }
        let staging = InstallMarker::with_staging(
            observation.owner,
            generation,
            identity,
            staging_binding,
            observation.documents,
        )
        .authorized()
        .unwrap();
        assert!(matches_stage(&observation, &staging, staging_binding));
        assert!(!observation.matches(&staging));
        let legacy = InstallMarker::new(observation.owner, generation, identity.from_build, identity.target_build);
        assert!(!observation.matches(&legacy));
        assert!(legacy.authorized().is_none());
        let restored: InstallMarker = serde_json::from_slice(&serde_json::to_vec(&final_marker).unwrap()).unwrap();
        assert_eq!(restored, final_marker);
        assert!(observation.matches(&restored));
        let token = UpdateReservation(generation);
        let mut reopened = UpdateControl::reopened(Some(restored));
        let ready = ReadinessFacts::default();
        assert!(reopened.active());
        assert_eq!(reopened.readiness(ready), UpdateReadiness::Busy);
        assert_eq!(reopened.reserve(ready), Err(UpdateReadiness::Busy));
        assert!(!reopened.ready(prior, ready));
        assert!(!reopened.ready(token, ready));
        assert!(!reopened.release(prior));
        assert!(!reopened.release(token));
        assert_eq!(reopened.marker, Some(restored));
        prior = token;
    }
}

#[test]
fn production_and_staging_schema_presence_matrix_is_mutually_exclusive() {
    let mut state = DEFAULT_SEED;
    let (observed, generation, identity, staging_binding) = fixture(0, &mut state);
    let base =
        InstallMarker::with_production(observed.owner, generation, identity, observed.binding, observed.documents);
    let base = serde_json::to_value(base).unwrap();
    // A separate truth table, not a reconstruction of valid_for's branches:
    // Valid patterns are (identity,docs,staging,production,authorized) bits,
    // paired with an optional production-only phase. Legacy schema 3 remains
    // decodable for a hold but never provides new authority or review eligibility.
    for schema in [0_u8, 1, 2, 3, 4, u8::MAX] {
        for bits in 0_u8..32 {
            for phase in [
                None,
                Some(ProductionInstallPhase::InitialConsentHeld),
                Some(ProductionInstallPhase::LateAttempted),
                Some(ProductionInstallPhase::LateEligibilityObserved),
                Some(ProductionInstallPhase::RefusedOrInterrupted),
            ] {
                let mut wire = base.clone();
                wire["schema"] = schema.into();
                for (field, bit, value) in [
                    ("identity", 1, serde_json::to_value(identity).unwrap()),
                    ("documents", 2, serde_json::to_value(observed.documents).unwrap()),
                    ("staging", 4, serde_json::to_value(staging_binding).unwrap()),
                    ("production", 8, serde_json::to_value(observed.binding).unwrap()),
                ] {
                    if bits & bit == 0 {
                        wire.as_object_mut().unwrap().remove(field);
                    } else {
                        wire[field] = value;
                    }
                }
                wire["final_authorized"] = (bits & 16 != 0).into();
                if let Some(phase) = phase {
                    wire["production_phase"] = serde_json::to_value(phase).unwrap();
                } else {
                    wire.as_object_mut().unwrap().remove("production_phase");
                }
                let expected = if phase.is_some() {
                    (schema, bits) == (4, 11)
                } else {
                    matches!((schema, bits), (1, 0) | (2, 7 | 23) | (3, 11 | 27))
                };
                let marker: InstallMarker = serde_json::from_value(wire).expect("syntactically valid synthetic marker");
                assert_eq!(marker.valid_for(observed.owner), expected, "schema={schema} mask={bits} phase={phase:?}");
                assert_eq!(marker.authorized().is_some(), phase.is_none() && (schema, bits) == (2, 7));
                assert_eq!(
                    observed.matches(&marker),
                    (schema, bits) == (4, 11) && phase == Some(ProductionInstallPhase::LateEligibilityObserved)
                );
                assert_eq!(
                    matches_stage(&observed, &marker, staging_binding),
                    phase.is_none() && (schema, bits) == (2, 23)
                );
            }
        }
    }
}

#[test]
fn production_phase_edges_are_monotone_and_never_mint_legacy_authority() {
    use ProductionInstallPhase::{InitialConsentHeld, LateAttempted, LateEligibilityObserved, RefusedOrInterrupted};
    let mut state = DEFAULT_SEED;
    let (observed, generation, identity, _) = fixture(0, &mut state);
    let initial =
        InstallMarker::with_production(observed.owner, generation, identity, observed.binding, observed.documents);
    let phases = [InitialConsentHeld, LateAttempted, LateEligibilityObserved, RefusedOrInterrupted];
    for (from, phase) in phases.into_iter().enumerate() {
        let mut wire = serde_json::to_value(initial).unwrap();
        wire["production_phase"] = serde_json::to_value(phase).unwrap();
        let marker: InstallMarker = serde_json::from_value(wire).unwrap();
        assert!(marker.valid_for(observed.owner));
        assert_eq!(marker.cancellation_phase(), from == 0);
        assert!(marker.authorized().is_none());
        for (to, next) in phases.into_iter().enumerate() {
            let advanced = marker.advanced_production(next);
            // Independent index table: only five strictly narrowing edges.
            assert_eq!(advanced.is_some(), matches!((from, to), (0, 1 | 3) | (1, 2 | 3) | (2, 3)));
            if let Some(advanced) = advanced {
                assert_eq!(advanced.production_phase(), Some(next));
                assert_eq!(advanced.identity, marker.identity);
                assert_eq!(advanced.documents, marker.documents);
                assert_eq!(advanced.production, marker.production);
                assert_eq!(advanced.generation, marker.generation);
                assert_eq!(advanced.owner, marker.owner);
                assert!(!advanced.final_authorized);
            }
        }
    }
}

#[test]
fn recovery_review_ticket_is_one_shot_and_cancellation_does_not_release() {
    let mut state = DEFAULT_SEED;
    let (observed, generation, identity, _) = fixture(0, &mut state);
    let initial =
        InstallMarker::with_production(observed.owner, generation, identity, observed.binding, observed.documents);
    let marker = initial
        .advanced_production(ProductionInstallPhase::LateAttempted)
        .unwrap()
        .advanced_production(ProductionInstallPhase::LateEligibilityObserved)
        .unwrap();
    let mut reopened = UpdateControl::reopened(Some(marker));
    let ticket = reopened.begin_review(&marker).unwrap();
    assert!(reopened.begin_review(&marker).is_none());
    let wrong = RecoveryReviewTicket { nonce: Uuid::nil(), marker: Box::new(marker) };
    assert!(!reopened.take_confirmed_review(&wrong));
    reopened.cancel_review(&wrong);
    assert_eq!(reopened.review, RecoveryReviewState::Pending(ticket.nonce));
    reopened.cancel_review(&ticket);
    assert_eq!(reopened.review, RecoveryReviewState::Idle);
    assert!(reopened.active());
    assert_eq!(reopened.marker, Some(marker));
    let fresh = reopened.begin_review(&marker).unwrap();
    assert_ne!(fresh.nonce, ticket.nonce);
    assert!(!reopened.take_confirmed_review(&ticket));
    assert!(reopened.take_confirmed_review(&fresh));
    assert!(!reopened.take_confirmed_review(&fresh));
    assert_eq!(reopened.review, RecoveryReviewState::Blocked);
    assert!(reopened.begin_review(&marker).is_none());
    // Test only the indicator after a hypothetical successful exact removal;
    // this does not supply or impersonate actual ControlLock/target proof.
    assert!(reopened.mark_review_released(&marker));
    assert_eq!(reopened.review, RecoveryReviewState::Released);
    assert!(reopened.active());
    assert_eq!(reopened.marker, Some(marker));
    assert!(reopened.reopened);
    assert_eq!(reopened.readiness(ReadinessFacts::default()), UpdateReadiness::Busy);
    assert!(!reopened.release(UpdateReservation(generation)));
    assert!(reopened.begin_review(&marker).is_none());
}

#[test]
fn recovery_review_refuses_wrong_phase_mode_and_same_generation_changed_marker() {
    let mut state = DEFAULT_SEED;
    let (observed, generation, identity, staging_binding) = fixture(0, &mut state);
    let initial =
        InstallMarker::with_production(observed.owner, generation, identity, observed.binding, observed.documents);
    let attempt = initial.advanced_production(ProductionInstallPhase::LateAttempted).unwrap();
    let marker = attempt.advanced_production(ProductionInstallPhase::LateEligibilityObserved).unwrap();
    let refused = marker.advanced_production(ProductionInstallPhase::RefusedOrInterrupted).unwrap();
    let staging_marker =
        InstallMarker::with_staging(observed.owner, generation, identity, staging_binding, observed.documents)
            .authorized()
            .unwrap();
    let legacy = InstallMarker::new(observed.owner, generation, identity.from_build, identity.target_build);
    let mut old_wire = serde_json::to_value(marker).unwrap();
    old_wire["schema"] = 3.into();
    old_wire["final_authorized"] = true.into();
    old_wire.as_object_mut().unwrap().remove("production_phase");
    let old: InstallMarker = serde_json::from_value(old_wire).unwrap();
    assert!(old.valid_for(observed.owner));
    for denied in [initial, attempt, refused, staging_marker, legacy, old] {
        let mut reopened = UpdateControl::reopened(Some(denied));
        assert!(reopened.begin_review(&denied).is_none());
        assert_eq!(reopened.review, RecoveryReviewState::Idle);
        assert!(reopened.active());
    }
    let mut outgoing =
        UpdateControl { active: Some(UpdateReservation(generation)), marker: Some(marker), ..UpdateControl::default() };
    assert!(outgoing.begin_review(&marker).is_none());
    let mut reopened = UpdateControl::reopened(Some(marker));
    let ticket = reopened.begin_review(&marker).unwrap();
    let mut changed = marker;
    changed.documents.as_mut().unwrap().library[0] ^= 1;
    reopened.marker = Some(changed);
    assert!(!reopened.take_confirmed_review(&ticket));
    assert_eq!(reopened.review, RecoveryReviewState::Blocked);
    assert!(!reopened.mark_review_released(&marker));
    assert!(reopened.begin_review(&changed).is_none());
    assert_eq!(reopened.marker, Some(changed));
}

#[test]
fn production_binding_rejects_empty_authority_and_aliased_control_parent() {
    let mut state = DEFAULT_SEED;
    let (observed, generation, identity, _) = fixture(1, &mut state);
    let reserved =
        InstallMarker::with_production(observed.owner, generation, identity, observed.binding, observed.documents);
    for field in 0..10 {
        let mut malformed = reserved;
        let binding = malformed.production.as_mut().unwrap();
        match field {
            0 => binding.control_dev = 0,
            1 => binding.control_ino = 0,
            2 => binding.parent_dev = 0,
            3 => binding.parent_ino = 0,
            4 => binding.app_path_sha256 = [0; 32],
            5 => binding.bundle_id_sha256 = [0; 32],
            6 => binding.key_sha256 = [0; 32],
            7 => binding.feed_sha256 = [0; 32],
            8 => {
                binding.parent_dev = binding.control_dev;
                binding.parent_ino = binding.control_ino;
            }
            _ => malformed.production = None,
        }
        assert!(!malformed.valid_for(observed.owner), "invalid binding {field}");
        assert!(malformed.authorized().is_none());
        assert!(malformed.advanced_production(ProductionInstallPhase::LateAttempted).is_none());
        assert!(!observed.matches(&malformed));
    }
    let mut separate_volumes = observed;
    // Equal inode numbers on two distinct devices are not aliases.
    separate_volumes.binding.parent_dev += 1;
    separate_volumes.binding.parent_ino = separate_volumes.binding.control_ino;
    let marker = InstallMarker::with_production(
        separate_volumes.owner,
        generation,
        identity,
        separate_volumes.binding,
        separate_volumes.documents,
    )
    .advanced_production(ProductionInstallPhase::LateAttempted)
    .unwrap()
    .advanced_production(ProductionInstallPhase::LateEligibilityObserved)
    .unwrap();
    assert!(separate_volumes.matches(&marker));
    assert!(!observed.matches(&marker));
}
