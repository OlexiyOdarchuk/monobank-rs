//! When a target that keeps failing is removed: no success for the whole failure TTL,
//! and at least three different events given up for it since it began to fail. Times are
//! on the API's clock; retries on tokio's paused one.

use monobank_core::BoxFuture;
use monobank_core::webhook::{Claim, ClaimToken, Deduper};

use super::super::super::deliver::Failure;
use super::super::super::{Accounts, Target};
use super::*;

const DAY: i64 = 24 * 60 * 60;
const REFUSED: Sent = Sent::Refused(Failure::Status(StatusCode::BAD_REQUEST));

/// A record that forgets at once, so that a repeated event is delivered again.
struct Forgetful;

impl Deduper for Forgetful {
    fn claim<'a>(
        &'a self,
        _key: &'a str,
        _lease: Duration,
    ) -> BoxFuture<'a, monobank_core::Result<Claim>> {
        Box::pin(async { Ok(Claim::Claimed(ClaimToken::new("t"))) })
    }

    fn confirm<'a>(&'a self, _key: &'a str) -> BoxFuture<'a, monobank_core::Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn release<'a>(
        &'a self,
        _key: &'a str,
        _token: &'a ClaimToken,
    ) -> BoxFuture<'a, monobank_core::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

/// A relay with one target, in the one slot of a key, whose answers the test sets.
struct World {
    relay: Relay,
    key: String,
    clock: TestClock,
    answer: Arc<Mutex<Sent>>,
    /// An attempt ends once it is open.
    gate: Arc<tokio::sync::Semaphore>,
}

impl World {
    async fn new() -> Self {
        Self::with(RelayApi::new(INGRESS), &TestClock::new(), None).await
    }

    /// `key`: the key of a target in the state file; without one, both are made.
    async fn with(config: RelayApi, clock: &TestClock, key: Option<String>) -> Self {
        let answer = Arc::new(Mutex::new(REFUSED));
        let gate = Arc::new(tokio::sync::Semaphore::new(1));
        let (now, open) = (Arc::clone(&answer), Arc::clone(&gate));
        let sender = Sender::Fake(Arc::new(
            move |_url: &Url, _forward: &super::super::super::Forward| {
                let answer = *now.lock().unwrap();
                let open = Arc::clone(&open);
                Box::pin(async move {
                    let _open = open.acquire().await.unwrap();
                    answer
                })
            },
        ));
        let mut api = api_with(config, None, clock);
        api.strict = sender.clone();
        api.privileged = sender.clone();
        // A stored target got the real client when it was loaded.
        for registration in &mut api.keys.write().targets {
            let old = &registration.target;
            let new = Target::registered(old.id().clone(), old.url().clone(), sender.clone());
            let (last_success, failing_since) = old.health();
            new.set_health(last_success, failing_since);
            registration.target = Arc::new(new);
        }
        let key = match key {
            Some(key) => key,
            None => {
                let key = issue_for_target(&api, 1).await;
                let set = call(&api, Method::POST, "/personal/webhook", &key, HOOK_BODY).await;
                assert_eq!(set.status, 200);
                key
            }
        };
        let relay = Relay::new(Vec::new(), Some(sender), Arc::new(Forgetful))
            .with_accounts(Accounts::Any)
            .with_api(Some(api));
        Self {
            relay,
            key,
            clock: clock.clone(),
            answer,
            gate,
        }
    }

    fn target(&self) -> Arc<Target> {
        Arc::clone(&self.relay.registrations(true)[0].target)
    }

    fn answers(&self, answer: Sent) {
        *self.answer.lock().unwrap() = answer;
    }

    async fn event(&self, id: &str) {
        bank_sends(&self.relay, "jar", id).await;
        rest().await;
    }

    async fn asks(&self, method: Method, path: &str, body: &str) {
        let answer = self
            .relay
            .serve(method, path, &token(&self.key), body.as_bytes(), None)
            .await;
        assert_eq!(answer.status(), 200);
    }

    async fn pause(&self, paused: bool) {
        let path = format!("/relay/v1/targets/{}", self.relay.targets()[0].id);
        let body = json!({ "paused": paused }).to_string();
        self.asks(Method::PATCH, &path, &body).await;
    }

    fn kept(&self) -> bool {
        !self.relay.targets().is_empty()
    }
}

/// Lets the deliveries and changes run.
async fn rest() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
}

#[tokio::test(start_paused = true)]
async fn two_failures_with_a_quiet_day_between_keep_the_target_and_a_third_removes_it() {
    let world = World::new().await;
    world.event("1").await;
    world.clock.advance(DAY + 1);
    world.event("2").await;
    assert!(world.kept());
    world.event("3").await;
    assert!(!world.kept());
}

#[tokio::test(start_paused = true)]
async fn any_number_of_failures_within_the_ttl_keeps_the_target() {
    let world = World::new().await;
    for n in 0..5 {
        world.event(&n.to_string()).await;
    }
    world.clock.advance(DAY);
    world.event("5").await;
    assert!(world.kept(), "24 h and no more");
    world.clock.advance(1);
    world.event("6").await;
    assert!(!world.kept());
}

#[tokio::test(start_paused = true)]
async fn repeats_of_one_event_count_once() {
    let world = World::new().await;
    world.event("1").await;
    world.clock.advance(DAY + 1);
    for _ in 0..5 {
        world.event("1").await;
        assert!(world.kept());
    }
    world.event("2").await;
    world.event("1").await;
    assert!(world.kept(), "two different events");
    world.event("3").await;
    assert!(!world.kept());
}

#[tokio::test(start_paused = true)]
async fn an_event_counts_once_its_last_attempt_failed() {
    let world = World::new().await;
    world.answers(Sent::Retry(Failure::Timeout));
    world.event("0").await;
    world.clock.advance(DAY + 1);
    for id in ["1", "2", "3"] {
        world.event(id).await;
    }
    // Four events failed, but each is still to be tried again.
    assert!(world.kept());
    tokio::time::sleep(Duration::from_secs(61)).await;
    rest().await;
    assert!(world.kept(), "the second attempts");
    tokio::time::sleep(Duration::from_secs(601)).await;
    rest().await;
    assert!(!world.kept(), "the third");
}

#[tokio::test(start_paused = true)]
async fn what_a_pause_drops_does_not_count() {
    let world = World::new().await;
    world.answers(Sent::Retry(Failure::Timeout));
    for id in ["1", "2", "3"] {
        world.event(id).await;
    }
    let target = world.target();
    world.pause(true).await;
    world.clock.advance(DAY + 1);
    assert_eq!(target.counters(), (0, 0, 0, 3), "dropped");
    assert!(target.lock().given_up.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_success_an_ended_pause_and_a_new_check_start_the_time_and_the_count_again() {
    for reset in ["success", "pause", "check"] {
        let world = World::new().await;
        world.event("1").await;
        world.event("2").await;
        world.clock.advance(DAY + 1);
        match reset {
            "success" => {
                world.answers(Sent::Delivered);
                world.event("3").await;
                world.answers(REFUSED);
            }
            "pause" => {
                world.pause(true).await;
                world.pause(false).await;
            }
            // One slot is set again with a new `GET`.
            _ => {
                world
                    .asks(Method::POST, "/personal/webhook", HOOK_BODY)
                    .await;
            }
        }
        for id in ["4", "5"] {
            world.event(id).await;
        }
        world.clock.advance(DAY);
        world.event("4").await;
        assert!(world.kept(), "{reset}: the time");
        world.clock.advance(1);
        world.event("5").await;
        assert!(world.kept(), "{reset}: two events since");
        world.event("6").await;
        assert!(!world.kept(), "{reset}");
    }
}

#[tokio::test(start_paused = true)]
async fn after_a_restart_the_time_goes_on_and_the_count_starts_again() {
    let path = temp_file("failing");
    let config = || RelayApi::new(INGRESS).state_file(&path);
    let clock = TestClock::new();
    let began = clock.get();
    let world = World::with(config(), &clock, None).await;
    world.event("1").await;
    world.event("2").await;
    world.relay.shutdown(Duration::from_secs(1)).await;
    let before = std::fs::read(&path).unwrap();
    let state: Value = serde_json::from_slice(&before).unwrap();
    let row = state["targets"][0].as_object().unwrap();
    let mut fields: Vec<&str> = row.keys().map(String::as_str).collect();
    fields.sort_unstable();
    // The format of plans/webhook-relay.md: nothing about the count.
    assert_eq!(
        fields,
        [
            "createdAt",
            "failingSince",
            "filter",
            "id",
            "lastSuccessAt",
            "owner",
            "paused",
            "slot",
            "url"
        ]
    );
    assert_eq!(row["failingSince"], began);

    clock.advance(DAY + 1);
    let world = World::with(config(), &clock, Some(world.key)).await;
    let keys = Arc::clone(&world.relay.api.as_ref().unwrap().keys);
    world.event("3").await;
    world.event("4").await;
    assert!(world.kept(), "two since the restart");
    keys.save_health().await;
    assert_eq!(std::fs::read(&path).unwrap(), before, "written the same");
    world.event("5").await;
    assert!(!world.kept());
    world.relay.shutdown(Duration::from_secs(1)).await;
}

/// The attempt of event `id` is in progress when the target is paused, and fails then.
async fn paused_during(world: &World, id: &str) {
    world.gate.forget_permits(1);
    world.event(id).await;
    assert_eq!(world.target().counters().1, 1, "in progress");
    world.pause(true).await;
    world.gate.add_permits(1);
    rest().await;
}

#[tokio::test(start_paused = true)]
async fn a_target_paused_during_an_attempt_is_not_removed_when_it_fails() {
    let world = World::new().await;
    for id in ["1", "2", "3"] {
        world.event(id).await;
    }
    world.clock.advance(DAY + 1);
    paused_during(&world, "4").await;
    assert!(world.kept());
    world.pause(false).await;
    for id in ["5", "6", "7"] {
        world.event(id).await;
    }
    assert!(world.kept(), "the time starts after the pause");
}

#[tokio::test(start_paused = true)]
async fn a_target_paused_before_its_removal_is_kept() {
    let world = World::new().await;
    for id in ["1", "2", "3"] {
        world.event(id).await;
    }
    world.clock.advance(DAY + 1);
    world.pause(true).await;
    let keys = Arc::clone(&world.relay.api.as_ref().unwrap().keys);
    keys.remove_failing(world.target()).await;
    assert!(world.kept());
}

#[tokio::test(start_paused = true)]
async fn an_attempt_that_ends_in_a_pause_adds_nothing() {
    let world = World::new().await;
    world.event("1").await;
    world.event("2").await;
    paused_during(&world, "3").await;
    assert_eq!(world.target().lock().given_up.len(), 2, "the count");

    let world = World::new().await;
    paused_during(&world, "1").await;
    assert_eq!(world.target().health(), (None, None), "the time");
}

#[tokio::test(start_paused = true)]
async fn a_target_that_recovered_before_its_removal_is_kept() {
    let world = World::new().await;
    for id in ["1", "2", "3"] {
        world.event(id).await;
    }
    world.clock.advance(DAY + 1);
    let keys = Arc::clone(&world.relay.api.as_ref().unwrap().keys);
    let target = world.target();
    // A delivery succeeded after another had asked for the removal.
    target.note_health(true, world.clock.get());
    Arc::clone(&keys).remove_failing(Arc::clone(&target)).await;
    assert!(world.kept());
    // Failing as long, but for two events only.
    target.note_health(false, world.clock.get());
    world.event("4").await;
    world.event("5").await;
    world.clock.advance(DAY + 1);
    keys.remove_failing(target).await;
    assert!(world.kept());
}

/// Without `shutdown` the state file is another relay's once what was queued is done: an
/// idle target's task does not keep it, one still sending does.
#[tokio::test(start_paused = true)]
async fn a_dropped_relay_keeps_the_state_file_until_its_targets_are_done() {
    let path = temp_file("dropped");
    let config = || RelayApi::new(INGRESS).state_file(&path);
    let free = || config().build_with(None, Arc::new(|| 0)).is_ok();
    let world = World::with(config(), &TestClock::new(), None).await;
    world.answers(Sent::Delivered);
    world.event("1").await;
    let World { relay, gate, .. } = world;
    assert!(!free());
    drop(relay);
    rest().await;
    assert!(free(), "idle");
    drop(gate);

    let path = temp_file("dropped-sending");
    let config = || RelayApi::new(INGRESS).state_file(&path);
    let free = || config().build_with(None, Arc::new(|| 0)).is_ok();
    let world = World::with(config(), &TestClock::new(), None).await;
    world.gate.forget_permits(1);
    world.event("1").await;
    let World { relay, gate, .. } = world;
    drop(relay);
    rest().await;
    assert!(!free(), "an attempt is in progress");
    gate.add_permits(1);
    rest().await;
    assert!(free(), "done");
}
