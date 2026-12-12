//! Uses the existing actual room/adapter, publication and guarded stream APIs.
use super::*;
use lanvox_transport::MediaSendAuthority;

fn local_publication(engine: &LanVoxEngine) -> Option<StreamMetadata> {
    let state = engine.state.read().unwrap();
    state.room_state.members[&state.endpoint.as_ref().unwrap().peer_id]
        .active_stream
        .clone()
}

#[tokio::test]
async fn exact_retirement_stops_actual_publication_and_preserves_old_bool_results() {
    let (engine, _) = lifecycle_engine().await;
    let root = MediaSendAuthority::new();
    let child = root.child().unwrap();
    let lease = engine.begin_local_stream_guarded(child.fence()).unwrap();
    assert!(engine.publish_local_stream(&lease, stream_test_metadata(), 1));
    let fact = engine.stop_local_stream_with_retirement(&lease).unwrap();
    assert!(fact.confirms(&engine, &lease));
    assert!(fact.confirms(&engine, &lease.clone()));
    assert_eq!(format!("{fact:?}"), "LocalStreamRetirement(<local>)");
    assert!(!child.fence().is_current());
    assert!(!engine.is_local_stream_current(&lease));
    assert!(local_publication(&engine).is_none());
    assert!(!engine.stop_local_stream(&lease));
    assert!(!engine.stop_local_stream_fail_closed(&lease));
    assert!(engine
        .stop_local_stream_with_retirement(&lease)
        .unwrap()
        .confirms(&engine, &lease));
    let pending = engine.begin_local_stream().unwrap();
    assert!(engine.stop_local_stream_fail_closed(&pending));
    assert!(!engine.stop_local_stream_fail_closed(&pending));
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn exact_retirement_of_stale_lease_preserves_published_successor() {
    let (engine, _) = lifecycle_engine().await;
    let first = engine.begin_local_stream().unwrap();
    assert!(engine.publish_local_stream(&first, stream_test_metadata(), 1));
    let root = MediaSendAuthority::new();
    let child = root.child().unwrap();
    let next = engine
        .replace_local_stream_guarded(&first, child.fence())
        .unwrap();
    assert!(engine.publish_local_stream(&next, stream_test_metadata(), 2));
    let before = engine.snapshot();
    let fact = engine.stop_local_stream_with_retirement(&first).unwrap();
    assert!(fact.confirms(&engine, &first));
    assert!(!fact.confirms(&engine, &next));
    assert!(child.fence().is_current());
    assert!(engine.is_local_stream_current(&next));
    assert_eq!(engine.snapshot(), before);
    assert!(!engine.stop_local_stream_fail_closed(&first));
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn exact_retirement_rejects_foreign_engine_even_with_identical_numbers() {
    let (engine, _) = lifecycle_engine().await;
    let (foreign, _) = lifecycle_engine().await;
    let root = MediaSendAuthority::new();
    let child = root.child().unwrap();
    let local = engine.begin_local_stream_guarded(child.fence()).unwrap();
    let foreign_root = MediaSendAuthority::new();
    let foreign_child = foreign_root.child().unwrap();
    let original = foreign
        .begin_local_stream_guarded(foreign_child.fence())
        .unwrap();
    // Test-only collision of correlation fields on a real foreign lease clone.
    // Its actual original resource and owner identity remain foreign.
    let mut collision = original.clone();
    collision.room_generation = local.room_generation;
    collision.stream_generation = local.stream_generation;
    assert_eq!(collision, local, "legacy equality compares numeric fields");
    let before = engine.snapshot();
    let foreign_before = foreign.snapshot();
    assert!(matches!(
        engine.stop_local_stream_with_retirement(&collision),
        Err(LocalStreamRetirementError::ForeignLease)
    ));
    assert!(child.fence().is_current() && foreign_child.fence().is_current());
    assert_eq!(engine.snapshot(), before);
    assert_eq!(foreign.snapshot(), foreign_before);
    let fact = engine.stop_local_stream_with_retirement(&local).unwrap();
    assert!(!fact.confirms(&engine, &collision));
    assert!(!fact.confirms(&foreign, &local));
    assert!(!fact.confirms(&foreign, &original));
    engine.leave_room().await.unwrap();
    foreign.leave_room().await.unwrap();
}

#[tokio::test]
async fn exact_retirement_proves_real_room_teardown_and_replacement_absence() {
    let (engine, _) = lifecycle_engine().await;
    let ticket = engine.snapshot().ticket.unwrap();
    let original = engine.begin_local_stream().unwrap();
    assert!(engine.publish_local_stream(&original, stream_test_metadata(), 1));
    engine.leave_room().await.unwrap();
    let empty_fact = engine.stop_local_stream_with_retirement(&original).unwrap();
    assert!(empty_fact.confirms(&engine, &original));
    engine.join_room(&ticket).await.unwrap();
    let next = engine.begin_local_stream().unwrap();
    assert_ne!(original.room_generation, next.room_generation);
    assert!(engine.publish_local_stream(&next, stream_test_metadata(), 1));
    let before = engine.snapshot();
    let fact = engine.stop_local_stream_with_retirement(&original).unwrap();
    assert!(fact.confirms(&engine, &original));
    assert!(!fact.confirms(&engine, &next));
    assert!(engine.is_local_stream_current(&next));
    assert_eq!(engine.snapshot(), before);
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn exact_retirement_cannot_use_changed_room_or_not_current_as_absence() {
    let (engine, _) = lifecycle_engine().await;
    let root = MediaSendAuthority::new();
    let child = root.child().unwrap();
    let lease = engine.begin_local_stream_guarded(child.fence()).unwrap();
    assert!(engine.publish_local_stream(&lease, stream_test_metadata(), 1));
    let room = engine.state.write().unwrap().room_generation.take();
    assert!(!engine.is_local_stream_current(&lease));
    assert!(matches!(
        engine.stop_local_stream_with_retirement(&lease),
        Err(LocalStreamRetirementError::Unconfirmed)
    ));
    assert!(!child.fence().is_current());
    assert!(engine.state.read().unwrap().local_stream_lease.is_some());
    assert!(local_publication(&engine).is_some());
    // Restore only the injected inconsistency to run the original room cleanup.
    engine.state.write().unwrap().room_generation = room;
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn exact_retirement_poison_remains_uncertain_despite_closed_fence() {
    let (engine, _) = lifecycle_engine().await;
    let root = MediaSendAuthority::new();
    let child = root.child().unwrap();
    let lease = engine.begin_local_stream_guarded(child.fence()).unwrap();
    assert!(engine.publish_local_stream(&lease, stream_test_metadata(), 1));
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _state = engine.state.write().unwrap();
        panic!("injected original publication transaction poison");
    }))
    .is_err());
    assert!(matches!(
        engine.stop_local_stream_with_retirement(&lease),
        Err(LocalStreamRetirementError::Unconfirmed)
    ));
    assert!(!child.fence().is_current());
    assert!(engine.state.is_poisoned());
    assert!(engine
        .state
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
        .local_stream_lease
        .is_some());
    assert!(!engine.stop_local_stream_fail_closed(&lease));
    engine.state.clear_poison(); // Test-only cleanup; production does not recover.
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn exact_retirement_failed_member_update_cannot_become_success_on_retry() {
    let (engine, _) = lifecycle_engine().await;
    let root = MediaSendAuthority::new();
    let child = root.child().unwrap();
    let lease = engine.begin_local_stream_guarded(child.fence()).unwrap();
    assert!(engine.publish_local_stream(&lease, stream_test_metadata(), 1));
    {
        let state = engine.state.write().unwrap();
        let sender = state.local_member_tx.as_ref().unwrap();
        let (owned, _) = sender.borrow().clone();
        sender.send_replace((owned, u64::MAX));
    }
    assert!(matches!(
        engine.stop_local_stream_with_retirement(&lease),
        Err(LocalStreamRetirementError::Unconfirmed)
    ));
    assert!(!child.fence().is_current());
    assert!(engine.state.read().unwrap().local_stream_lease.is_none());
    assert!(engine.state.read().unwrap().local_member_tx.is_none());
    assert!(local_publication(&engine).is_some());
    assert!(matches!(
        engine.stop_local_stream_with_retirement(&lease),
        Err(LocalStreamRetirementError::Unconfirmed)
    ));
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn exact_retirement_checks_publication_even_when_original_slot_is_missing() {
    let (engine, _) = lifecycle_engine().await;
    let lease = engine.begin_local_stream().unwrap();
    assert!(engine.publish_local_stream(&lease, stream_test_metadata(), 1));
    // An interrupted private mutation is not evidence of publication removal.
    engine.state.write().unwrap().local_stream_lease = None;
    assert!(matches!(
        engine.stop_local_stream_with_retirement(&lease),
        Err(LocalStreamRetirementError::Unconfirmed)
    ));
    assert!(local_publication(&engine).is_some());
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn exact_retirement_of_resize_epoch_never_covers_current_replacement() {
    let (engine, _) = lifecycle_engine().await;
    let root = MediaSendAuthority::new();
    let child = root.child().unwrap();
    let original = engine.begin_local_stream_guarded(child.fence()).unwrap();
    assert!(engine.publish_local_stream(&original, stream_test_metadata(), 1));
    child.revoke();
    assert!(engine.suspend_local_stream_for_resize(&original));
    assert!(!child.fence().is_current());
    assert!(engine.is_local_stream_current(&original));
    assert!(engine.state.read().unwrap().local_stream_lease.is_some());
    // Suspend closes the old fence/publication, but retains its original slot.
    let fresh = root.child().unwrap();
    let next = engine
        .replace_local_stream_guarded(&original, fresh.fence())
        .unwrap();
    assert!(engine.publish_local_stream(&next, stream_test_metadata(), 2));
    let before = engine.snapshot();
    let old_fact = engine.stop_local_stream_with_retirement(&original).unwrap();
    assert!(old_fact.confirms(&engine, &original));
    assert!(!old_fact.confirms(&engine, &next));
    assert!(fresh.fence().is_current());
    assert_eq!(engine.snapshot(), before);
    let current_fact = engine.stop_local_stream_with_retirement(&next).unwrap();
    assert!(current_fact.confirms(&engine, &next));
    assert!(!fresh.fence().is_current());
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn exact_retirement_actually_removes_suspended_slot_after_fence_closure() {
    let (engine, _) = lifecycle_engine().await;
    let root = MediaSendAuthority::new();
    let child = root.child().unwrap();
    let lease = engine.begin_local_stream_guarded(child.fence()).unwrap();
    assert!(engine.publish_local_stream(&lease, stream_test_metadata(), 1));
    child.revoke();
    assert!(engine.suspend_local_stream_for_resize(&lease));
    assert!(!child.fence().is_current());
    assert!(local_publication(&engine).is_none());
    assert!(engine.state.read().unwrap().local_stream_lease.is_some());
    let fact = engine.stop_local_stream_with_retirement(&lease).unwrap();
    assert!(fact.confirms(&engine, &lease));
    assert!(engine.state.read().unwrap().local_stream_lease.is_none());
    engine.leave_room().await.unwrap();
}
