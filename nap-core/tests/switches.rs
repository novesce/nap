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
