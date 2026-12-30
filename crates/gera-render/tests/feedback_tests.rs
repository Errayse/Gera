#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Приоритетный стриминг страниц DAG по обратной связи GPU (Этап 15).

use gera_render::meshlet::{unit_capsule, unit_sphere};
use gera_render::virtual_geometry::feedback::{
    FeedbackStreamConfig, PageRequest, PageSlots, decode_feedback, page_dependencies,
};
use gera_render::virtual_geometry::{ClusterDag, DagBuildOptions, GeometryStreamer, StreamConfig};

fn assets() -> Vec<ClusterDag> {
    vec![
        ClusterDag::build(&unit_sphere(40, 20), DagBuildOptions::default()).unwrap(),
        ClusterDag::build(&unit_capsule(40, 10), DagBuildOptions::default()).unwrap(),
    ]
}

fn all_requests(a: &[ClusterDag]) -> Vec<PageRequest> {
    let mut v = Vec::new();
    for (ai, d) in a.iter().enumerate() {
        for (p, info) in d.pages.iter().enumerate() {
            if !info.pinned {
                v.push(PageRequest { asset: ai, page: p, priority: 1.0 + (p % 7) as f32 });
            }
        }
    }
    v
}

#[test]
fn decode_feedback_maps_slots_to_requests() {
    let a = assets();
    let slots = PageSlots::new(&a);
    assert!(!slots.is_empty());
    let page = a[1].pages.iter().position(|p| !p.pinned).unwrap();
    let mut words = vec![0u32; slots.len()];
    words[slots.slot(1, page).unwrap() as usize] = 2.5f32.to_bits();
    let r = decode_feedback(&slots, &words).unwrap();
    assert_eq!(r, vec![PageRequest { asset: 1, page, priority: 2.5 }]);
    assert!(decode_feedback(&slots, &words[..words.len() - 1]).is_err());
}

#[test]
fn big_budget_loads_everything_with_dependencies_first() {
    let a = assets();
    let mut s = GeometryStreamer::new(&a, StreamConfig::default()).unwrap();
    let cfg = FeedbackStreamConfig { batch_bytes: 64 * 1024, max_batches_per_frame: 64 };
    let st = s.stream_feedback(&a, &all_requests(&a), &cfg).unwrap();
    assert!(st.loaded_pages > 0);
    assert_eq!(st.evicted_pages, 0);
    assert_eq!(st.deferred_pages, 0);
    assert!(st.multi_dag_batches >= 1, "пакеты содержат страницы нескольких DAG");
    for (ai, p, _, _) in s.resident_pages() {
        for d in page_dependencies(&a[ai], p) {
            assert!(s.is_resident(ai, d), "зависимость {ai}:{d} страницы {p}");
        }
    }
    let total: usize = a.iter().map(|d| d.pages.len()).sum();
    assert_eq!(s.resident_pages().len(), total);
}

#[test]
fn small_budget_evicts_low_priority_and_keeps_pinned() {
    let a = assets();
    let pinned: usize = a.iter().map(ClusterDag::pinned_bytes).sum();
    let extra: usize = a.iter().flat_map(|d| d.pages.iter()).filter(|p| !p.pinned).map(|p| p.decoded_bytes).sum();
    let budget = pinned + extra / 3;
    let mut s = GeometryStreamer::new(&a, StreamConfig { memory_bytes: budget, ..StreamConfig::default() }).unwrap();
    let cfg = FeedbackStreamConfig { batch_bytes: 32 * 1024, max_batches_per_frame: 64 };
    // Кадр 1: низкий приоритет для всех страниц ассета 0.
    let low: Vec<PageRequest> = all_requests(&a).into_iter().filter(|r| r.asset == 0).map(|r| PageRequest { priority: 0.5, ..r }).collect();
    let s1 = s.stream_feedback(&a, &low, &cfg).unwrap();
    assert!(s1.resident_bytes <= budget);
    // Кадр 2: высокий приоритет для ассета 1 — страницы ассета 0 вытесняются.
    let high: Vec<PageRequest> = all_requests(&a).into_iter().filter(|r| r.asset == 1).map(|r| PageRequest { priority: 50.0, ..r }).collect();
    let s2 = s.stream_feedback(&a, &high, &cfg).unwrap();
    assert!(s2.resident_bytes <= budget, "{} > {budget}", s2.resident_bytes);
    assert!(s2.evicted_pages > 0, "вытеснение по приоритету");
    for (ai, d) in a.iter().enumerate() {
        for (p, info) in d.pages.iter().enumerate() {
            if info.pinned {
                assert!(s.is_resident(ai, p), "закреплённая страница {ai}:{p}");
            }
        }
    }
    // Детерминизм: повтор того же потока запросов даёт ту же статистику.
    let mut s_b = GeometryStreamer::new(&a, StreamConfig { memory_bytes: budget, ..StreamConfig::default() }).unwrap();
    assert_eq!(s_b.stream_feedback(&a, &low, &cfg).unwrap(), s1);
    assert_eq!(s_b.stream_feedback(&a, &high, &cfg).unwrap(), s2);
}
