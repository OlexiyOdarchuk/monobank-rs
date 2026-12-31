//! Providers API (corporate): the company itself. Apply with the company's key, follow
//! the application, then manage the company: its settings, contacts, name and webhook.
//!
//! ```sh
//! export MONO_CORPORATE_KEY_FILE=private.pem
//! cargo run -p monobank --example corporate_provider --features corporate -- status
//! ```
//!
//! The commands: `apply` (with the `MONO_CORPORATE_*` variables of `apply` below),
//! `status`, `cancel`, `settings`, `email <address>`, `rename <name>`, `cancel-rename`,
//! `webhook <https url>`, `no-webhook`. Every command but `status` and `settings`
//! changes your company's data at the bank, so it runs only with
//! `MONO_ALLOW_CORPORATE=yes-change-my-company`; without it the program says what the
//! command would change and makes no call. `cargo test -p monobank --example
//! corporate_provider --features corporate` runs the tests.

use monobank::corporate::{
    Client, CompanyUpdate, CorporateKey, KeyRefused, Registration, RegistrationStatus,
};

// region: consent
/// The variable that says the company's data may be changed, and the one value that does.
const CONSENT_VAR: &str = "MONO_ALLOW_CORPORATE";
const CONSENT: &str = "yes-change-my-company";

/// What a command changes at the bank; `None` for one that only reads, or is unknown.
fn change_of(command: &str) -> Option<&'static str> {
    Some(match command {
        "apply" => "applies to use the API in your company's name",
        "cancel" => "withdraws your company's application",
        "email" => "replaces your company's contact e-mail",
        "rename" => "asks the bank to rename your company",
        "cancel-rename" => "withdraws the request to rename your company",
        "webhook" => "replaces the webhook address of your company, for all its clients",
        "no-webhook" => "removes the webhook of your company: the events of all its clients stop",
        _ => return None,
    })
}

/// Whether the command may run. The error is what to tell the person running it.
fn check_agreed(command: &str, var: impl Fn(&str) -> Option<String>) -> Result<(), String> {
    match change_of(command) {
        Some(change) if var(CONSENT_VAR).as_deref() != Some(CONSENT) => Err(format!(
            "`{command}` {change}. To go on, set {CONSENT_VAR}={CONSENT} and run it again."
        )),
        _ => Ok(()),
    }
}
// endregion

// region: next_step
/// What the applicant does next, for each state of the application.
fn next_step(status: &RegistrationStatus) -> &'static str {
    match status {
        RegistrationStatus::Draft => {
            "finish it in the cabinet at https://api.monobank.ua/ and sign the agreement"
        }
        RegistrationStatus::WaitSigner => {
            "a sole proprietor or a director signs the agreement with the cabinet's QR code"
        }
        RegistrationStatus::WaitSignAs => "choose in the cabinet on whose behalf to sign",
        RegistrationStatus::WaitSign => "the owner signs the agreement in the monobank app",
        RegistrationStatus::New => "the bank reviews it by hand, usually within 3 working days",
        RegistrationStatus::Approved => "approved: the key works",
        RegistrationStatus::Declined => "declined by the bank",
        RegistrationStatus::SignRejected
        | RegistrationStatus::SignExpired
        | RegistrationStatus::Canceled => "it has ended: apply again to go on",
        // `Failed` comes back from `register` as an error, and a state this SDK does not
        // know yet is in the cabinet.
        _ => "see the application in the cabinet at https://api.monobank.ua/",
    }
}
// endregion

fn var(name: &str) -> Result<String, Box<dyn std::error::Error>> {
    std::env::var(name).map_err(|_| format!("set {name}").into())
}

// region: apply
/// Applies through the API; applying in the cabinet at <https://api.monobank.ua/> is the
/// same and easier. The bank checks the signature with the key's public half, which the
/// client adds to the application.
async fn apply(client: &Client) -> Result<(), Box<dyn std::error::Error>> {
    let registration =
        // A square PNG or JPEG of at most 200 KB.
        Registration::new(std::fs::read(var("MONO_CORPORATE_LOGO_FILE")?)?)
            .name(var("MONO_CORPORATE_NAME")?)
            // What the API is for: at most 94 characters.
            .description("Budgeting for our customers")
            .contact_person(var("MONO_CORPORATE_CONTACT")?)
            // 10 or 12 digits: the monobank client who finishes the application.
            .phone(var("MONO_CORPORATE_PHONE")?)
            .email(var("MONO_CORPORATE_EMAIL")?);
    let status = client.register(&registration).await?;
    println!("The application is {status}: {}", next_step(&status));
    Ok(())
}
// endregion

// region: status
/// The bank reviews by hand: asking once an hour is plenty.
async fn status(client: &Client) -> Result<(), Box<dyn std::error::Error>> {
    let state = client.registration_status().await?;
    println!(
        "The application is {}: {}",
        state.status,
        next_step(&state.status)
    );
    if let Some(key_id) = &state.key_id {
        // The `X-Key-Id` of every call; the client sends it on its own.
        println!("The key's id: {key_id}");
    }
    Ok(())
}
// endregion

// region: settings
async fn settings(client: &Client) -> Result<(), Box<dyn std::error::Error>> {
    let settings = client.settings().await?;
    match &settings.permission {
        Some(letters) => println!("{} may ask clients for: {letters}", settings.name),
        None => println!("The bank did not say what {} may ask for.", settings.name),
    }
    // The only way to read the webhook. The URL itself is a secret of yours: not logged.
    let webhook = if settings.webhook.is_some() {
        "set"
    } else {
        "not set"
    };
    println!("The webhook is {webhook}.");
    if let Some(request) = &settings.rename_request {
        println!("A rename to {:?} is {:?}.", request.name, request.status);
    }
    if let Some(request) = &settings.permission_request {
        println!(
            "Asked for {:?}, given {:?} ({:?}).",
            request.requested, request.granted, request.status
        );
    }
    Ok(())
}
// endregion

// region: update
/// The contacts, the logo and the permissions change at once; the name has its own call.
async fn email(client: &Client, address: &str) -> Result<(), Box<dyn std::error::Error>> {
    let company = client.update(&CompanyUpdate::new().email(address)).await?;
    println!("Updated; the application is {:?}.", company.status);
    Ok(())
}
// endregion

// region: rename
/// The name is in the agreement: the owner signs a new one in the app, then the bank's
/// operator reviews it. The old name stays until then.
async fn rename(client: &Client, name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let company = client.rename(name).await?;
    if let Some(request) = &company.rename_request {
        println!("The rename is {:?}.", request.status);
    }
    Ok(())
}

async fn cancel_rename(client: &Client) -> Result<(), Box<dyn std::error::Error>> {
    client.cancel_rename().await?;
    println!("The rename is cancelled.");
    Ok(())
}
// endregion

// region: webhook
/// One webhook for every client who gave access. Serve a receiver built with
/// `corporate::webhook::Receiver::builder().corporate()` at the URL first: the bank POSTs an empty body there before it answers.
async fn webhook(client: &Client, url: Option<&str>) -> Result<(), Box<dyn std::error::Error>> {
    match url {
        Some(url) => client.set_webhook(url).await?,
        None => client.delete_webhook().await?,
    }
    let set = client.settings().await?.webhook.is_some();
    println!("The webhook is {}.", if set { "set" } else { "removed" });
    Ok(())
}
// endregion

async fn cancel(client: &Client) -> Result<(), Box<dyn std::error::Error>> {
    let status = client.cancel_registration().await?;
    println!("The application is {status}.");
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    check_agreed(args.first().copied().unwrap_or("status"), |name| {
        std::env::var(name).ok()
    })?;
    let key = CorporateKey::from_pem_file(var("MONO_CORPORATE_KEY_FILE")?)?;
    let client = Client::new(key);
    // region: refused
    let done = match args.as_slice() {
        ["apply"] => apply(&client).await,
        ["status"] | [] => status(&client).await,
        ["cancel"] => cancel(&client).await,
        ["settings"] => settings(&client).await,
        ["email", address] => email(&client, address).await,
        ["rename", name] => rename(&client, name).await,
        ["cancel-rename"] => cancel_rename(&client).await,
        ["webhook", url] => webhook(&client, Some(url)).await,
        ["no-webhook"] => webhook(&client, None).await,
        _ => Err("unknown command; see the top of this file".into()),
    };
    // An approved key can still be refused: since 2026-12-05, until the company signs
    // the bank's new agreement (monobank staff, the API developer chat).
    if let Err(error) = &done
        && let Some(error) = error.downcast_ref::<monobank::corporate::Error>()
    {
        match KeyRefused::of(error) {
            Some(KeyRefused::AgreementNotSigned) => {
                eprintln!("Sign the agreement in the cabinet at https://api.monobank.ua/");
            }
            Some(KeyRefused::UnknownKey) => {
                eprintln!(
                    "The key is not approved yet (run `status`), or the agreement is not \
                     signed (the cabinet at https://api.monobank.ua/)."
                );
            }
            Some(KeyRefused::InvalidSignature) => {
                eprintln!("The key is not the one registered under its id.");
            }
            _ => {}
        }
    }
    // endregion
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_changes_the_company_needs_the_exact_value() {
        let run = |command: &str, value: Option<&str>| {
            check_agreed(command, |name| {
                assert_eq!(name, "MONO_ALLOW_CORPORATE");
                value.map(str::to_owned)
            })
        };
        for command in [
            "apply",
            "cancel",
            "email",
            "rename",
            "cancel-rename",
            "webhook",
            "no-webhook",
        ] {
            assert_eq!(run(command, Some("yes-change-my-company")), Ok(()));
            for other in [None, Some(""), Some("yes"), Some("yes-change-my-company ")] {
                let told = run(command, other).unwrap_err();
                assert!(
                    told.contains("MONO_ALLOW_CORPORATE=yes-change-my-company"),
                    "{told}"
                );
            }
        }
        for command in ["status", "settings"] {
            assert_eq!(run(command, None), Ok(()));
        }
    }

    #[test]
    fn each_state_says_what_to_do() {
        // The texts follow the docs of `RegistrationStatus`.
        let cases = [
            (RegistrationStatus::Draft, "finish it in the cabinet"),
            (
                RegistrationStatus::WaitSigner,
                "sole proprietor or a director",
            ),
            (RegistrationStatus::WaitSignAs, "on whose behalf"),
            (RegistrationStatus::WaitSign, "in the monobank app"),
            (RegistrationStatus::New, "3 working days"),
            (RegistrationStatus::Approved, "approved"),
            (RegistrationStatus::Declined, "declined"),
            (RegistrationStatus::SignRejected, "apply again"),
            (RegistrationStatus::SignExpired, "apply again"),
            (RegistrationStatus::Canceled, "apply again"),
        ];
        for (status, words) in cases {
            let step = next_step(&status);
            assert!(step.contains(words), "{status}: {step}");
        }
    }

    #[test]
    fn a_state_this_sdk_does_not_know_points_to_the_cabinet() {
        let status = RegistrationStatus::from("SomethingNew");
        let step = next_step(&status);
        assert!(step.contains("cabinet"), "{step}");
    }
}
