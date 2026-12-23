//! Virtual time where several threads run on it.

use std::thread;
use std::time::Duration;

use pscale_blob::{VirtualTime, block_on};
use tokio::sync::oneshot;

#[test]
fn what_another_thread_does_is_waited_for() {
    let (done, wait) = oneshot::channel();
    let other = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        done.send(1).unwrap();
    });
    assert_eq!(block_on(&VirtualTime::new(), wait), Ok(1));
    other.join().unwrap();
}
