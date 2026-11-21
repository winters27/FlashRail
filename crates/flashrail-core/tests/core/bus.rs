//! Change events reach their subscribers, on the publisher's thread, with no lock held.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use flashrail_core::bus::{Bus, Event};

struct Renamed;
impl Event for Renamed {
    const NAME: &'static str = "test://renamed";
    type Payload = String;
}

struct Counted;
impl Event for Counted {
    const NAME: &'static str = "test://counted";
    type Payload = u32;
}

#[test]
fn a_payload_reaches_its_subscribers_and_no_others() {
    let bus = Bus::new();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let counted = Arc::new(AtomicUsize::new(0));

    let into = seen.clone();
    let _names = bus.subscribe::<Renamed>(move |name| into.lock().unwrap().push(name.clone()));
    let count = counted.clone();
    let _numbers = bus.subscribe::<Counted>(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
    });

    bus.publish::<Renamed>("notes".to_string());

    assert_eq!(*seen.lock().unwrap(), vec!["notes".to_string()]);
    assert_eq!(counted.load(Ordering::SeqCst), 0, "another event's subscriber was called");
}

#[test]
fn dropping_the_subscription_unsubscribes() {
    let bus = Bus::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let subscription = bus.subscribe::<Counted>(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
    });

    bus.publish::<Counted>(1);
    assert_eq!(bus.subscribers::<Counted>(), 1);
    drop(subscription);
    bus.publish::<Counted>(2);

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(bus.subscribers::<Counted>(), 0);
}

#[test]
fn a_callback_runs_on_the_publishing_thread() {
    let bus = Bus::new();
    let thread = Arc::new(Mutex::new(None));
    let into = thread.clone();
    let _s = bus.subscribe::<Counted>(move |_| {
        *into.lock().unwrap() = Some(std::thread::current().id());
    });

    bus.publish::<Counted>(7);

    assert_eq!(*thread.lock().unwrap(), Some(std::thread::current().id()));
}

#[test]
fn a_callback_may_subscribe_and_publish_without_a_deadlock() {
    let bus = Arc::new(Bus::new());
    let kept = Arc::new(Mutex::new(Vec::new()));
    let names = Arc::new(Mutex::new(Vec::new()));

    let inner_bus = bus.clone();
    let inner_kept = kept.clone();
    let inner_names = names.clone();
    let _outer = bus.subscribe::<Counted>(move |n| {
        let into = inner_names.clone();
        inner_kept
            .lock()
            .unwrap()
            .push(inner_bus.subscribe::<Renamed>(move |s| into.lock().unwrap().push(s.clone())));
        inner_bus.publish::<Renamed>(format!("from {n}"));
    });

    let (done, finished) = std::sync::mpsc::channel();
    let publisher = bus.clone();
    std::thread::spawn(move || {
        publisher.publish::<Counted>(3);
        let _ = done.send(());
    });

    if finished.recv_timeout(std::time::Duration::from_secs(5)).is_err() {
        // The publisher holds the bus's lock for good; dropping the
        // subscription would wait on it too and hang this case instead of failing it.
        std::mem::forget(_outer);
        panic!("publishing from inside a callback deadlocked");
    }
    assert_eq!(*names.lock().unwrap(), vec!["from 3".to_string()]);
}
