use gera_ui::{
    UiTree, build_quads, demo_hud_spec, rasterize_rgba, ui_json_schema, write_ui_png,
};

fn must<T, E: std::fmt::Display>(res: Result<T, E>, ctx: &str) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("{ctx}: {e}"),
    }
}

#[test]
fn demo_hud_layout_is_valid_and_bitwise_deterministic() {
    let spec = demo_hud_spec();
    let mut tree_a = must(UiTree::from_spec(&spec), "tree_a");
    let mut tree_b = must(UiTree::from_spec(&spec), "tree_b");

    let snap_a = tree_a.snapshot();
    let snap_b = tree_b.snapshot();
    assert_eq!(snap_a, snap_b);
    assert_eq!(snap_a.layout_hash, snap_b.layout_hash);
    assert_eq!(snap_a.node_count, 7);
    assert_eq!(snap_a.interactive_count, 1);

    let Some(top_node) = tree_a.node_by_id("top_bar") else {
        panic!("missing top_bar");
    };
    let top = top_node.bounds;
    let Some(bottom_node) = tree_a.node_by_id("bottom_bar") else {
        panic!("missing bottom_bar");
    };
    let bottom = bottom_node.bounds;
    assert!((top.width - 608.0).abs() < 1e-3);
    assert!((top.height - 56.0).abs() < 1e-3);
    assert!(bottom.y > top.y + top.height);

    let Some(btn_node) = tree_a.node_by_id("action_btn") else {
        panic!("missing action_btn");
    };
    let btn = btn_node.bounds;
    let hit = tree_a.hit_test(btn.x + btn.width * 0.5, btn.y + btn.height * 0.5);
    assert_eq!(hit, Some("action_btn"));
    assert_eq!(tree_a.hit_test(2.0, 2.0), None);
}

#[test]
fn retained_mutations_update_snapshot_and_hash() {
    let mut tree = must(UiTree::from_spec(&demo_hud_spec()), "tree");
    let h1 = tree.snapshot().layout_hash;

    must(tree.set_text("fps_badge", "120 HZ TURBO"), "set_text");
    must(tree.set_progress("health_bar", 0.42), "set_progress");
    let snap2 = tree.snapshot();
    assert_ne!(h1, snap2.layout_hash);

    must(tree.set_visible("action_btn", false), "set_visible");
    let snap3 = tree.snapshot();
    assert_eq!(snap3.interactive_count, 0);
}

#[test]
fn quads_and_png_rasterizer_are_deterministic() {
    let mut tree_a = must(UiTree::from_spec(&demo_hud_spec()), "tree_a");
    let mut tree_b = must(UiTree::from_spec(&demo_hud_spec()), "tree_b");

    let qa = build_quads(&mut tree_a);
    let qb = build_quads(&mut tree_b);
    assert_eq!(qa, qb);
    assert!(qa.len() >= 6);

    let (wa, ha, rgba_a) = rasterize_rgba(&mut tree_a);
    let (wb, hb, rgba_b) = rasterize_rgba(&mut tree_b);
    assert_eq!((wa, ha), (640, 360));
    assert_eq!((wa, ha), (wb, hb));
    assert_eq!(rgba_a, rgba_b);

    let out_path = std::env::temp_dir().join("gera_ui_test_hud.png");
    let (pw, ph) = must(write_ui_png(&mut tree_a, &out_path), "write_ui_png");
    assert_eq!((pw, ph), (640, 360));
    let meta = must(std::fs::metadata(&out_path), "metadata");
    assert!(meta.len() > 200);
    let _ = std::fs::remove_file(&out_path);

    assert!(ui_json_schema().is_object());
}
