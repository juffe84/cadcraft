//! Concrete pile commands preserve their five member handles when an editable pose changes.
use cadcraft_doc::EntityKind;
use cadcraft_engine::Session;
use serde_json::json;

#[test]
fn pile_edit_keeps_group_members_and_undo_restores_the_pose() {
    let mut session = Session::new();
    let placed = session.execute("pile.place", &json!({"bottom":[0.0,0.0,0.0],"top":[0.0,0.0,2.0],"yaw":0.0,"width":0.35})).unwrap();
    let original = &placed["piles"][0];
    let group = original["group"].as_str().unwrap().to_owned();
    let handles = original["handles"].clone();
    let original_bottom = original["bottom"].clone();
    let original_top = original["top"].clone();
    assert_eq!(handles.as_array().unwrap().len(), 5);
    assert_eq!(session.doc().unwrap().model.len(), 5);

    let target_bottom = json!([1.0, 2.0, 3.0]);
    let target_top = json!([2.0, 4.0, 8.0]);
    session.execute("pile.edit", &json!({"group":group,"bottom":target_bottom.clone(),"top":target_top.clone(),"yaw":0.3,"width":0.4})).unwrap();
    let listed = session.execute("pile.list", &json!({})).unwrap();
    assert_eq!(listed["piles"][0]["handles"], handles);
    assert_eq!(listed["piles"][0]["bottom"], target_bottom);
    assert_eq!(listed["piles"][0]["top"], target_top);
    assert!(session.doc().unwrap().model.iter().all(|e| matches!(&e.kind, EntityKind::Line(_))));

    session.execute("u", &json!({})).unwrap();
    let restored = session.execute("pile.list", &json!({})).unwrap();
    assert_eq!(restored["piles"][0]["handles"], handles);
    assert_eq!(restored["piles"][0]["bottom"], original_bottom);
    assert_eq!(restored["piles"][0]["top"], original_top);
}

#[test]
fn pile_edit_reads_groups_without_color_support_metadata() {
    let mut session = Session::new();
    let placed = session.execute("pile.place", &json!({"bottom":[0.0,0.0,0.0],"top":[0.0,0.0,2.0],"width":0.35})).unwrap();
    let group = placed["piles"][0]["group"].as_str().unwrap().to_owned();
    let handles = session.doc().unwrap().groups[0].members.clone();
    // Rewrite the stored JSON in the old schema: it predates `colorSupport`.
    for handle in handles {
        session
            .doc_mut()
            .unwrap()
            .modify_entity(handle, |entity| {
                cadcraft_doc::road::store_metadata(
                    &mut entity.common,
                    "CADCRAFT_PILE",
                    r#"{"bottom":[0,0,0],"top":[0,0,2],"yaw":0,"width":0.35,"supportCount":0,"supportedFaces":0,"rms":0,"estimatedBottom":false}"#,
                );
            })
            .unwrap();
    }
    let listed = session.execute("pile.list", &json!({})).unwrap();
    assert_eq!(listed["piles"][0]["group"], group);
    assert!(listed["piles"][0].get("colorSupport").is_none());

    session.execute("pile.edit", &json!({"group":group,"bottom":[1.0,0.0,0.0],"top":[1.0,0.0,2.0]})).unwrap();
    assert_eq!(session.execute("pile.list", &json!({})).unwrap()["piles"][0]["bottom"], json!([1.0, 0.0, 0.0]));
}
