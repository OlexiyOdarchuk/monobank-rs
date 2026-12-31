//! State files another version or go-monobank-sdk wrote (`tests/data/relay-interop`, whose
//! README says what they hold), and the writer of ours, which go-monobank-sdk reads.

use super::*;
use crate::webhook::relay::{Registration, Target, TargetOwner};

const CREATED: i64 = 946_684_800;
const LATEST: i64 = 253_402_207_200;
const NAMED: &str = "Бот \"Донатики\" 🥰";

fn sample(dir: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/relay-interop")
        .join(dir)
        .join("state.json");
    std::fs::read(path).unwrap()
}

/// A scope with every field, as the samples have it.
fn every_field() -> Filter {
    Filter::from_json(
        br#"{"accounts":["account-1","jar-1"],"direction":"credit","minAmount":0,
            "maxAmount":9223372036854775807,"currencyCodes":[980,840],
            "mcc":[5411,[5811,5814]],"categories":["Groceries","Restaurants"],"hold":false}"#,
    )
    .unwrap()
}

fn config(path: &Path) -> RelayApi {
    RelayApi::new("https://relay.example.com/mono/hook")
        .admin_secret(ADMIN.into())
        .account_token_check(Client::new("x"))
        .account_client_id(ClientId::from("c1"))
        .state_file(path)
}

/// The keys or targets of a state file, by id.
fn rows(file: &[u8], list: &str) -> std::collections::BTreeMap<String, Value> {
    let file: Value = serde_json::from_slice(file).unwrap();
    let rows = file[list].as_array().unwrap();
    let by_id: std::collections::BTreeMap<_, _> = rows
        .iter()
        .map(|row| (row["id"].as_str().unwrap().to_owned(), row.clone()))
        .collect();
    assert_eq!(by_id.len(), rows.len(), "no id twice");
    by_id
}

#[tokio::test]
async fn a_state_file_of_either_sdk_loads_whole_and_is_written_again_the_same() {
    for dir in ["go", "rust"] {
        let file = sample(dir);
        let path = temp_file(&format!("interop-{dir}"));
        std::fs::write(&path, &file).unwrap();
        let mut api = api_with(config(&path), None, &TestClock::new());
        fake_targets(&mut api, Sent::Delivered);

        let keys = api.keys.list();
        assert_eq!(keys.len(), 3, "{dir}: every key but the expired one");
        let key = |name: &str| keys.iter().find(|key| key.name == name).unwrap();
        let named = key(NAMED);
        assert_eq!(named.max_targets, 3, "{dir}");
        assert_eq!(named.scope, every_field(), "{dir}");
        let seconds = |at: Option<jiff::Timestamp>| at.map(jiff::Timestamp::as_second);
        assert_eq!(seconds(named.expires_at), Some(LATEST), "{dir}");
        assert_eq!(named.created_at.as_second(), CREATED, "{dir}");
        assert_eq!(seconds(named.last_used_at), Some(CREATED), "{dir}");
        assert_eq!(key("phone").scope, Filter::default().accounts(["jar-1"]));
        let plain = key("");
        assert!(plain.scope.is_empty(), "{dir}");
        assert_eq!((plain.expires_at, plain.last_used_at), (None, None));

        let targets = api.registrations(true);
        assert_eq!(targets.len(), 16, "{dir}");
        for target in &targets {
            assert!(!target.held_back, "{dir}: {target:?}");
        }
        assert_eq!(targets.iter().filter(|t| t.paused).count(), 2, "{dir}");

        // A change writes the file: only the expired key and its target go.
        let same = KeyUpdate::new().name("");
        api.keys
            .update(plain.id.clone(), same.into())
            .await
            .unwrap();
        let written = std::fs::read(&path).unwrap();
        let (mut want_keys, mut want_targets) = (rows(&file, "keys"), rows(&file, "targets"));
        assert_eq!((want_keys.len(), want_targets.len()), (4, 17), "{dir}");
        let expired = want_keys
            .iter()
            .find(|(_, key)| key["name"] == "expired")
            .map(|(id, _)| id.clone())
            .unwrap();
        want_keys.remove(&expired);
        want_targets.retain(|_, target| target["owner"] != expired);
        for key in want_keys.values_mut() {
            if key["expiresAt"].as_i64().is_some_and(|at| at > LATEST) {
                key["expiresAt"] = json!(LATEST);
            }
        }
        assert_eq!(rows(&written, "keys"), want_keys, "{dir}");
        assert_eq!(rows(&written, "targets"), want_targets, "{dir}");
    }
}

/// Writes `state.json` with the relay's own writer, into the directory in
/// `RELAY_INTEROP_OUT`. Every time in it is in January 2000.
#[tokio::test(start_paused = true)]
#[ignore = "writes a sample for go-monobank-sdk; needs RELAY_INTEROP_OUT"]
async fn write_interop_state() {
    let out = PathBuf::from(std::env::var_os("RELAY_INTEROP_OUT").expect("RELAY_INTEROP_OUT"));
    let path = temp_file("write-interop");
    let clock = TestClock::new();
    clock.0.store(CREATED, Ordering::SeqCst);
    let time = clock.clone();
    let url = Url::parse("https://static.example.com/hook", false).unwrap();
    let fixed = Registration {
        target: Arc::new(Target::new(
            url,
            crate::webhook::relay::Rule::Filter(Filter::default()),
        )),
        owner: TargetOwner::Static,
        slot: false,
        paused: false,
        held_back: false,
        created: CREATED,
        filter: Filter::default(),
        revision: 0,
        recovered: false,
    };
    let mut api = config(&path)
        .build_full(None, &[fixed], Arc::new(move || time.get()))
        .unwrap();
    fake_targets(&mut api, Sent::Delivered);

    let issue = async |request: KeyRequest| {
        let issued = api.keys.issue(request.into()).await.unwrap();
        (issued.info.id, issued.key.expose_secret().to_owned())
    };
    let latest = jiff::Timestamp::from_second(LATEST).unwrap();
    let request = KeyRequest::new(NAMED).scope(every_field()).max_targets(3);
    let (named_id, named) = issue(request.expires_at(latest)).await;
    let (plain, _) = issue(KeyRequest::new("")).await;
    let request = KeyRequest::new("phone").scope(Filter::default().accounts(["jar-1"]));
    let (_, phone) = issue(request).await;
    let day_later = jiff::Timestamp::from_second(CREATED + 86_400).unwrap();
    let (expired, _) = issue(KeyRequest::new("expired").expires_at(day_later)).await;

    let add = async |owner: TargetOwner, url: &str, slot: bool, filter: Option<Filter>| {
        let added = api.add_target(owner, url, slot, filter).await;
        added.unwrap().0.target
    };
    let pause = async |target: Arc<Target>| {
        let path = format!("/relay/v1/targets/{}", target.id());
        let answer = call(&api, Method::PATCH, &path, ADMIN, r#"{"paused":true}"#).await;
        assert_eq!(answer.status, 200);
    };
    let named_owner = || TargetOwner::Key(named_id.clone());
    let budget = "https://budget.example.com/mono/hook?a=1&b=2";
    add(named_owner(), budget, true, Some(every_field())).await;
    let budget = "https://budget.example.com:8443/paused";
    pause(add(named_owner(), budget, true, None).await).await;
    let url = "https://plain.example.com/";
    add(TargetOwner::Key(plain.clone()), url, true, None).await;
    let url = "https://expired.example.com/";
    add(TargetOwner::Key(expired), url, true, None).await;
    let used = call(&api, Method::GET, "/relay/v1/whoami", &named, "").await;
    assert_eq!(used.status, 200);
    let used = call(&api, Method::GET, NEXT, &phone, "").await;
    assert_eq!(used.status, 204);

    let (account, admin) = (TargetOwner::Account, TargetOwner::Admin);
    let url = "https://account.example.com/hook";
    let healthy = add(account.clone(), url, true, None).await;
    let debit = Filter::default().direction(Direction::Debit);
    let url = "https://account.example.com/extra";
    add(account, url, false, Some(debit)).await;
    let url = "https://admin.example.com/hook";
    let failing = add(admin.clone(), url, true, None).await;
    let url = "https://admin.example.com/paused";
    pause(add(admin.clone(), url, false, None).await).await;
    let url = "https://adopted.example.com/hook";
    add(TargetOwner::Adopted, url, false, None).await;
    for (n, filter) in [
        r#"{"accounts":["account-1"]}"#,
        r#"{"direction":"credit"}"#,
        r#"{"minAmount":100}"#,
        r#"{"maxAmount":0}"#,
        r#"{"currencyCodes":[0,999]}"#,
        r#"{"mcc":[[0,9999]]}"#,
        r#"{"categories":["Unknown"]}"#,
        r#"{"hold":true}"#,
    ]
    .into_iter()
    .enumerate()
    {
        let url = format!("https://filter.example.com/{n}");
        let filter = Filter::from_json(filter.as_bytes()).unwrap();
        add(admin.clone(), &url, false, Some(filter)).await;
        // The validations have a limit a minute.
        clock.advance(60);
        tokio::time::advance(Duration::from_secs(60)).await;
    }
    healthy.set_health(Some(clock.get()), None);
    failing.set_health(None, Some(clock.get()));
    // One more change saves the times above.
    let same = KeyUpdate::new().name("");
    api.keys.update(plain, same.into()).await.unwrap();
    std::fs::copy(&path, out.join("state.json")).unwrap();
}
