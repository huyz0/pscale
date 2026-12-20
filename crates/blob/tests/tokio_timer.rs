//! The production timer, on Tokio's paused clock so the test takes no real time.

use std::time::Duration;

use pscale_blob::{Timer, TokioTimer};

#[test]
fn tokio_timer_measures_from_its_creation_and_sleeps() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap();
    rt.block_on(async {
        let timer = TokioTimer::default();
        assert_eq!(timer.now().as_nanos(), 0);
        timer.sleep(Duration::from_millis(250)).await;
        let now = timer.now().as_nanos();
        assert!((250_000_000..260_000_000).contains(&now), "{now}");
        let copy = timer;
        assert!(copy.now().as_nanos() >= now);
    });
}
