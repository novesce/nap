use anyhow::Result;
use nap_core::{Engine, LiveEngine, NapParams};

#[test]
fn rejection_fade_reuse_and_idle_switch_preserve_alignment() -> Result<()> {
    let bypass: NapParams = serde_json::from_str(r#"{"bypass":true}"#)?;
    let quiet: NapParams = serde_json::from_str(r#"{"input_db":-6.0206}"#)?;
    let initial = Engine::new(&bypass, 256, 48000)?;
    let (mut live, mut sender) = LiveEngine::pair(Box::new(initial))?;
    let input = [[0.1; 2]; 64];
    let mut output = [[0.; 2]; 64];
    let invalid = NapParams {
        ceiling_db: 2.0,
        ..quiet.clone()
    };
    assert!(sender.enqueue(&invalid).is_err());
    assert!(!sender.switching());
    for _ in 0..8 {
        live.process_hop(&input, &mut output)?;
    }
    assert!((output[63][0] - 0.1).abs() < 1e-6);
    sender.enqueue(&quiet)?;
    assert!(sender.switching());
    assert!(sender.enqueue(&bypass).is_err());
    let mut prev = 0.1;
    for _ in 0..15 {
        live.process_hop(&input, &mut output)?;
        for [left, right] in output {
            assert!((left - right).abs() < 1e-6);
            assert!((left - prev).abs() < 0.0002);
            prev = left;
        }
    }
    assert!((prev - 0.05).abs() < 1e-6);
    assert!(!sender.switching());
    sender.enqueue(&bypass)?;
    assert!(sender.switching());
    live.idle()?;
    assert!(!sender.switching());
    for _ in 0..4 {
        live.process_hop(&input, &mut output)?;
        assert!(output.iter().flatten().all(|s| s.abs() < 1e-6));
    }
    live.process_hop(&input, &mut output)?;
    assert!((output[0][0] - 0.1).abs() < 1e-6);
    sender.enqueue(&quiet)?;
    Ok(())
}

#[test]
fn nvidia_silence_preserves_apex_tails_and_quiet_resume() -> Result<()> {
    let silent = [[0.; 2]; 512];
    let mut impulse = silent;
    impulse[511] = [0.55, -0.4];
    let mut quiet = silent;
    quiet[0] = [1e-7, -2e-7];
    let mut expected = silent;
    let mut actual = silent;
    for preset in ["apex", "apex-horizon"] {
        let params = NapParams::load(preset)?;
        let make = || LiveEngine::pair(Box::new(Engine::new(&params, 2048, 48000)?));
        let (mut full, _control) = make()?;
        let (mut guarded, mut control) = make()?;
        guarded.enable_nvidia_guard()?;
        let mut resumed = false;
        for i in 0..530 {
            let input = match i {
                0 => &impulse,
                514 => &quiet,
                _ => &silent,
            };
            full.process_hop(input, &mut expected)?;
            guarded.process_hop(input, &mut actual)?;
            assert_eq!(guarded.skipping_silence(), (470..514).contains(&i));
            for (a, b) in actual.as_flattened().iter().zip(expected.as_flattened()) {
                assert!((a - b).abs() < 1e-9, "{preset} hop {i}: {a} vs {b}");
                resumed |= i >= 514 && a.abs() > 1e-8;
            }
        }
        assert!(resumed);
        // Reusing the spare must not inherit the previous preset's policy.
        control.enqueue(&NapParams {
            sub_bass: 0.2,
            ..params
        })?;
        guarded.idle()?;
        for _ in 0..500 {
            guarded.process_hop(&silent, &mut actual)?;
            assert!(!guarded.skipping_silence());
        }
    }
    Ok(())
}
