//! One test per binary keeps other test threads out of the allocator counts.
use anyhow::Result;
use nap_core::{Engine, LiveEngine, NapParams};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use std::alloc::System;

#[global_allocator]
static ALLOCATOR: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

#[test]
fn steady_state_has_no_rust_heap_traffic() -> Result<()> {
    let mut engine = Engine::new(&NapParams::default(), 2048, 48000)?;
    let input = [[0.04, -0.03]; 512];
    let mut out = [[0.0; 2]; 512];
    let counter = Region::new(ALLOCATOR);
    for _ in 0..64 {
        engine.process_hop(&input, &mut out)?;
    }
    let counts = counter.change();
    assert_eq!(counts.allocations, 0);
    assert_eq!(counts.deallocations, 0);
    assert_eq!(counts.reallocations, 0);
    assert!(out.iter().flatten().all(|s| s.is_finite()));
    // Publishing can allocate, but warming up, fading and retiring a
    // replacement on the worker must not hit the host allocator either.
    let (mut live, mut control) = LiveEngine::pair(Box::new(engine))?;
    control.enqueue(&serde_json::from_str(r#"{"bypass":true}"#)?)?;
    let fade = Region::new(ALLOCATOR);
    for _ in 0..10 {
        live.process_hop(&input, &mut out)?;
    }
    let counts = fade.change();
    assert_eq!(counts.allocations, 0);
    assert_eq!(counts.deallocations, 0);
    assert_eq!(counts.reallocations, 0);
    Ok(())
}
